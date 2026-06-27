# VM Debugger — Phase 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the bundled C Wren VM a source-level debug hook driven from Rust: install a hook, hit a line breakpoint, pause the VM thread, read the call stack, and resume — proven by tests, with no DAP layer yet.

**Architecture:** A guarded `DEBUG_HOOK()` is patched into the C interpreter's `DISPATCH` chokepoint at build time (only under the `debug` cargo feature). The hook calls a single process-global Rust trampoline that dispatches on **thread-local** session state. When a breakpoint line is hit, the trampoline parks the VM thread inside the hook and services commands (`StackTrace`, `Continue`) over channels from a controller (`DebugSession`) on another thread. All C-state reads happen on the VM thread inside the hook via small `shimDebug*` FFI functions.

**Tech Stack:** Rust (`wren-core` crate), C (`ext/wren` patched in `build.rs`, `csrc/shim.c`), `std::sync::mpsc`, `std::thread`, FFI.

## Global Constraints

- All debug code is behind the **`debug` cargo feature** on `wren-core`. Default builds compile neither the C patch nor the Rust `debug` module. The C patch is applied only when `CARGO_FEATURE_DEBUG` is set (checked in `build.rs`).
- **One process-global trampoline, installed idempotently, never uninstalled at the C level.** `shimSetDebugHook` always receives the same `debug_hook_trampoline`. Behavior is entirely thread-local: when a thread has no session, the trampoline is a no-op. This makes parallel `cargo test` safe despite the single global C hook pointer.
- C patches use `str::replacen`/`replace` with an `assert_ne!` guard after each, matching the existing `patch_wren_vm_c` style, so an upstream `ext/wren` bump that moves an anchor fails loudly at build time.
- Rust edition / lints / version come from the workspace; do not add dependencies (only `std`).
- Follow existing FFI conventions in `crates/wren-core/src/vm/ffi.rs`: opaque types as `pub enum Foo {}`, `c_int`/`c_char`/`c_uchar` from `std::os::raw`.

---

## File Structure

- `crates/wren-core/Cargo.toml` — add `debug` feature.
- `crates/wren-core/build.rs` — add `patch_wren_vm_debug`, called from `patch_wren_vm_c` when the feature is on; add `rerun-if-env-changed`.
- `crates/wren-core/csrc/shim.c` + `shim.h` — add `shimDebugCurrentLine`, `shimDebugFrameCount`, `shimDebugFrameLine`, `shimDebugFrameName`.
- `crates/wren-core/src/vm/ffi.rs` — add `ObjFiber` opaque type + `extern` decls for the debug shims (and `shimSetDebugHook`, gated).
- `crates/wren-core/src/vm/debug.rs` — **new**: trampoline, thread-local hook, `DebugSession`/`DebugHook`, `FrameInfo`.
- `crates/wren-core/src/vm/mod.rs` — `pub mod debug` (gated) + `CWrenVm::attach_debugger`/`detach_debugger`.
- `crates/wren-core/tests/debug_phase1.rs` — **new**: integration test via the public API.

---

## Task 1a: Plumb real per-instruction source lines (prerequisite, always-on)

**Why this was added:** Discovered during Task 1 — `build_c_function_static` fills
`ObjFn.debug.sourceLines` with a constant `0` (`shimFillSourceLines(vm, c_fn, 0, …)`),
so every instruction maps to line 0. The debugger's ip→line mapping (and the C VM's
runtime-error stack traces) depend on real lines. This task plumbs them through, NOT
feature-gated. Scope is the `interpret` path + its nested functions; other serialize
call sites pass an empty table (line 0, unchanged) for now.

**Files:**
- Modify: `crates/wren-core/src/vm/serialize.rs` (add `LineTable`, `source_lines` field, thread param)
- Modify: `crates/wren-core/src/vm/mod.rs` (call sites + fill at `build_c_function_static`)
- Modify: `crates/wren-core/csrc/shim.h` + `shim.c` (`shimSetSourceLines`)
- Modify: `crates/wren-core/src/vm/ffi.rs` (`shimSetSourceLines` decl, NOT gated)

**Interfaces produced:**
- `pub struct LineTable` with `LineTable::new(&str)`, `LineTable::empty()`, `line_at(usize) -> i32` (1-based; 0 when empty).
- `SerializedFunction.source_lines: Vec<i32>` (length == `code.len()`).
- `serialize(function, function_pool, line_table: &LineTable) -> SerializedFunction` (signature gains the table).
- C: `void shimSetSourceLines(WrenVM* vm, ObjFn* fn, const int* lines, int count)`.

See the brief at `.superpowers/sdd/task-1a-brief.md` for full step-by-step code.

---

## Task 1: C hook patch + line shim + hook fires

Establishes the entire C surface and proves the hook fires once per instruction with a correct line, using a single-threaded line observer.

**Files:**
- Modify: `crates/wren-core/Cargo.toml` (features table)
- Modify: `crates/wren-core/build.rs` (add `patch_wren_vm_debug`, wire it in, rerun-if-env-changed)
- Modify: `crates/wren-core/csrc/shim.h` (declare `shimDebugCurrentLine`)
- Modify: `crates/wren-core/csrc/shim.c` (define `shimDebugCurrentLine`)
- Modify: `crates/wren-core/src/vm/ffi.rs` (add `ObjFiber`, debug externs)
- Create: `crates/wren-core/src/vm/debug.rs` (observer-only version + test)
- Modify: `crates/wren-core/src/vm/mod.rs` (`pub mod debug` gated)

**Interfaces:**
- Produces (C, in patched `wren_vm.c`): `void shimSetDebugHook(WrenDebugHookFn fn)` where `typedef void (*WrenDebugHookFn)(WrenVM*, ObjFiber*, uint8_t*)`.
- Produces (C, in `shim.c`): `int shimDebugCurrentLine(ObjFiber* fiber)` — source line for the top frame's current `ip`, or `-1`.
- Produces (Rust, `vm::debug`): `pub fn install_observer()`, `pub fn take_observed() -> Vec<i32>`; private `extern "C" fn debug_hook_trampoline(*mut WrenVM, *mut ObjFiber, *mut c_uchar)`.
- Produces (Rust, `ffi`): `pub enum ObjFiber {}`; gated externs `shimSetDebugHook`, `shimDebugCurrentLine`.

- [ ] **Step 1: Add the `debug` feature**

In `crates/wren-core/Cargo.toml`, under `[features]`:

```toml
[features]
default = ["libm-arch"]
libm-arch = ["libm/arch"]            # Use platform-specific asm for libm (disable for Miri)
force-soft-floats = ["libm/force-soft-floats"]  # Force software float impl (for Miri)
debug = []                           # Source-level debugger hook in the C VM
```

- [ ] **Step 2: Add the C debug patch to `build.rs`**

Add this function near `patch_wren_vm_c` (after it, before its closing or as a sibling fn):

```rust
/// Applies the debug-hook patches to wren_vm.c. Only called when the `debug`
/// feature is enabled. Adds a global hook pointer + setter, a `DEBUG_HOOK()`
/// macro, and call sites at both dispatch variants.
fn patch_wren_vm_debug(src: &str) -> String {
    // D1: globals + setter, inserted before runInterpreter.
    let anchor =
        "static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)";
    let globals = "// [patched by build.rs] Debug hook (enabled by `debug` feature).\n\
        typedef void (*WrenDebugHookFn)(WrenVM* vm, ObjFiber* fiber, uint8_t* ip);\n\
        static WrenDebugHookFn wrenDebugHook = NULL;\n\
        void shimSetDebugHook(WrenDebugHookFn fn) { wrenDebugHook = fn; }\n\n";
    let d1 = src.replacen(anchor, &format!("{globals}{anchor}"), 1);
    assert_ne!(src, d1.as_str(), "wren_vm.c debug globals patch target not found");

    // D2: define DEBUG_HOOK after the no-trace branch of the trace macro.
    let trace_anchor =
        "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)\n  #endif";
    let macro_def = format!(
        "{trace_anchor}\n\n  \
         // [patched by build.rs] Debug hook fires each instruction when installed.\n  \
         #define DEBUG_HOOK() do {{ if (wrenDebugHook != NULL) {{ STORE_FRAME(); \
         wrenDebugHook(vm, fiber, ip); }} }} while (false)"
    );
    let d2 = d1.replacen(trace_anchor, &macro_def, 1);
    assert_ne!(d1.as_str(), d2.as_str(), "wren_vm.c DEBUG_HOOK macro anchor not found");

    // D3: call DEBUG_HOOK at both dispatch sites (computed-goto + switch).
    let d3 = d2.replace(
        "DEBUG_TRACE_INSTRUCTIONS();",
        "DEBUG_TRACE_INSTRUCTIONS(); DEBUG_HOOK();",
    );
    assert_ne!(d2.as_str(), d3.as_str(), "wren_vm.c dispatch call-site anchor not found");

    d3
}
```

Then wire it into `patch_wren_vm_c` just before `fs::write(out_dir.join("wren_vm.c"), patched).unwrap();` — rename the final binding so it threads through:

```rust
    // Debug-hook patches — only when the `debug` feature is enabled.
    let patched = if env::var_os("CARGO_FEATURE_DEBUG").is_some() {
        patch_wren_vm_debug(&patched)
    } else {
        patched
    };

    fs::write(out_dir.join("wren_vm.c"), patched).unwrap();
```

And add a rerun trigger near the other `cargo:rerun-if-changed` lines in `main`:

```rust
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_DEBUG");
```

- [ ] **Step 3: Declare and define the line shim**

In `crates/wren-core/csrc/shim.h`, before `#endif // SHIM_H`, after the Execution section:

```c
// ── Debug inspection ───────────────────────────────────────────────────

// Source line for the top frame's current instruction pointer, or -1.
int shimDebugCurrentLine(ObjFiber* fiber);
```

In `crates/wren-core/csrc/shim.c`, append:

```c
// ── Debug inspection ───────────────────────────────────────────────────

int shimDebugCurrentLine(ObjFiber* fiber)
{
    if (fiber == NULL || fiber->numFrames == 0) return -1;
    CallFrame* frame = &fiber->frames[fiber->numFrames - 1];
    ObjFn* fn = frame->closure->fn;
    int offset = (int)(frame->ip - fn->code.data);
    if (offset < 0 || offset >= fn->code.count) return -1;
    return fn->debug->sourceLines.data[offset];
}
```

- [ ] **Step 4: Add FFI declarations**

In `crates/wren-core/src/vm/ffi.rs`, add the opaque fiber type next to the other opaque types (after `pub enum ObjModule {}`):

```rust
pub enum ObjFiber {}
```

At the end of the `// ── Shim API ──` extern block region, add a feature-gated block:

```rust
// ── Debug hook API (feature = "debug") ─────────────────────────────────

#[cfg(feature = "debug")]
extern "C" {
    pub fn shimSetDebugHook(
        hook: Option<extern "C" fn(*mut WrenVM, *mut ObjFiber, *mut c_uchar)>,
    );
    pub fn shimDebugCurrentLine(fiber: *mut ObjFiber) -> c_int;
}
```

(Confirm `c_uchar` is imported in `ffi.rs`; it is already used by `shimEmitBytes`.)

- [ ] **Step 5: Create the observer-only debug module**

Create `crates/wren-core/src/vm/debug.rs`:

```rust
//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. Phase 1 (this module's first form) only observes the
//! line sequence; later phases add breakpoints and inspection.

use std::cell::RefCell;
use std::os::raw::c_uchar;

use super::ffi::{self, ObjFiber, WrenVM};

thread_local! {
    static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

struct HookState {
    last_line: i32,
    observed: Vec<i32>,
}

extern "C" fn debug_hook_trampoline(_vm: *mut WrenVM, fiber: *mut ObjFiber, _ip: *mut c_uchar) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(state) = guard.as_mut() else { return };
        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        if line < 0 || line == state.last_line {
            return;
        }
        state.last_line = line;
        state.observed.push(line);
    });
}

/// Install a line-observing hook on the current thread.
pub fn install_observer() {
    HOOK.with(|h| {
        *h.borrow_mut() = Some(HookState {
            last_line: -1,
            observed: Vec::new(),
        });
    });
    unsafe {
        ffi::shimSetDebugHook(Some(debug_hook_trampoline));
    }
}

/// Take the line sequence observed since `install_observer`.
pub fn take_observed() -> Vec<i32> {
    HOOK.with(|h| {
        h.borrow_mut()
            .as_mut()
            .map(|s| std::mem::take(&mut s.observed))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use crate::vm::CWrenVm;

    #[test]
    fn hook_observes_line_sequence() {
        super::install_observer();
        let mut vm = CWrenVm::new(|_| {});
        vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3").unwrap();
        let lines = super::take_observed();
        assert!(
            lines.contains(&1) && lines.contains(&2) && lines.contains(&3),
            "expected lines 1, 2, 3 to be observed, got {lines:?}"
        );
    }
}
```

In `crates/wren-core/src/vm/mod.rs`, register the module beside the other `mod` declarations (e.g. after `pub mod serialize;`):

```rust
#[cfg(feature = "debug")]
pub mod debug;
```

- [ ] **Step 6: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::hook_observes_line_sequence -- --nocapture`
Expected: PASS. (A failure naming a missing `shim` symbol means a `build.rs` anchor did not match — check the `assert_ne!` messages.)

- [ ] **Step 7: Verify the feature is truly off by default**

Run: `cargo build -p wren-core`
Expected: builds with no debug symbols compiled (the `debug` module and C patch are absent).

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/Cargo.toml crates/wren-core/build.rs \
        crates/wren-core/csrc/shim.c crates/wren-core/csrc/shim.h \
        crates/wren-core/src/vm/ffi.rs crates/wren-core/src/vm/debug.rs \
        crates/wren-core/src/vm/mod.rs
git commit -m "feat(debug): add C interpreter debug hook + line observation (phase 1)"
```

---

## Task 2: DebugSession — breakpoint pause/resume across threads

Replaces the observer with the real channel-based session: breakpoints, pause-in-hook, resume. Proves the threading model.

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs` (rewrite to channel model)
- Modify: `crates/wren-core/src/vm/mod.rs` (`attach_debugger`/`detach_debugger`)

**Interfaces:**
- Consumes: `ffi::shimSetDebugHook`, `ffi::shimDebugCurrentLine` (Task 1).
- Produces: `pub struct DebugSession`; `pub struct DebugHook`; `DebugSession::new(HashSet<i32>) -> (DebugSession, DebugHook)`; `DebugSession::wait_stopped(&self) -> Option<i32>`; `DebugSession::resume(&self)`; `pub fn install(DebugHook)`; `pub fn uninstall()`. (`stack_trace` and `FrameInfo` arrive in Task 3.)
- Produces: `CWrenVm::attach_debugger(&mut self, hook: DebugHook)`; `CWrenVm::detach_debugger(&mut self)`.

- [ ] **Step 1: Write the failing test**

Replace the `tests` module in `crates/wren-core/src/vm/debug.rs` with:

```rust
#[cfg(test)]
mod tests {
    use super::DebugSession;
    use crate::vm::CWrenVm;
    use std::collections::HashSet;

    #[test]
    fn pauses_and_resumes_at_breakpoint() {
        let (session, hook) = DebugSession::new(HashSet::from([2]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(2));
        session.resume();
        assert!(handle.join().unwrap(), "interpret should succeed after resume");
    }
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::pauses_and_resumes_at_breakpoint`
Expected: FAIL to compile — `DebugSession`, `attach_debugger`, `detach_debugger` not found.

- [ ] **Step 3: Rewrite `debug.rs` to the channel model**

Replace everything above the `#[cfg(test)]` module in `crates/wren-core/src/vm/debug.rs` with:

```rust
//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. On a breakpoint line the trampoline parks the VM thread
//! inside the hook and services commands from a [`DebugSession`] controller
//! over channels until told to resume.

use std::cell::RefCell;
use std::collections::HashSet;
use std::os::raw::c_uchar;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::ffi::{self, ObjFiber, WrenVM};

thread_local! {
    static HOOK: RefCell<Option<DebugHook>> = const { RefCell::new(None) };
}

enum DebugCommand {
    Continue,
}

enum DebugEvent {
    Stopped { line: i32 },
    Terminated,
}

/// VM-thread side of a debug session. Install with [`install`] (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting.
pub struct DebugHook {
    breakpoints: HashSet<i32>,
    last_line: i32,
    cmd_rx: Receiver<DebugCommand>,
    event_tx: Sender<DebugEvent>,
}

/// Controller side of a debug session. Lives on the driver thread.
pub struct DebugSession {
    cmd_tx: Sender<DebugCommand>,
    event_rx: Receiver<DebugEvent>,
}

impl DebugSession {
    /// Create a controller + hook pair that breaks on the given source lines.
    pub fn new(breakpoints: HashSet<i32>) -> (DebugSession, DebugHook) {
        let (cmd_tx, cmd_rx) = channel();
        let (event_tx, event_rx) = channel();
        (
            DebugSession { cmd_tx, event_rx },
            DebugHook {
                breakpoints,
                last_line: -1,
                cmd_rx,
                event_tx,
            },
        )
    }

    /// Block until the VM stops at a breakpoint. Returns the line, or `None`
    /// if the program terminated without stopping again.
    pub fn wait_stopped(&self) -> Option<i32> {
        match self.event_rx.recv() {
            Ok(DebugEvent::Stopped { line }) => Some(line),
            _ => None,
        }
    }

    /// Resume execution until the next breakpoint or termination.
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(DebugCommand::Continue);
    }
}

extern "C" fn debug_hook_trampoline(_vm: *mut WrenVM, fiber: *mut ObjFiber, _ip: *mut c_uchar) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        if line < 0 || line == hook.last_line {
            return;
        }
        hook.last_line = line;
        if !hook.breakpoints.contains(&line) {
            return;
        }

        // Pause: notify the controller and service commands until resumed.
        let _ = hook.event_tx.send(DebugEvent::Stopped { line });
        while let Ok(cmd) = hook.cmd_rx.recv() {
            match cmd {
                DebugCommand::Continue => break,
            }
        }
    });
}

/// Install `hook` on the current thread and register the global trampoline.
///
/// The trampoline is process-global and is never uninstalled at the C level;
/// behavior is gated entirely on thread-local state, so reinstalling the same
/// trampoline from many threads is safe.
pub fn install(hook: DebugHook) {
    HOOK.with(|h| *h.borrow_mut() = Some(hook));
    unsafe {
        ffi::shimSetDebugHook(Some(debug_hook_trampoline));
    }
}

/// Clear the current thread's hook and signal termination to the controller.
pub fn uninstall() {
    HOOK.with(|h| {
        if let Some(hook) = h.borrow_mut().take() {
            let _ = hook.event_tx.send(DebugEvent::Terminated);
        }
    });
}
```

- [ ] **Step 4: Add `attach_debugger`/`detach_debugger` to `CWrenVm`**

In `crates/wren-core/src/vm/mod.rs`, inside `impl CWrenVm`, add:

```rust
    /// Attach a debugger hook to this VM's thread. Call before `interpret`.
    #[cfg(feature = "debug")]
    pub fn attach_debugger(&mut self, hook: self::debug::DebugHook) {
        self::debug::install(hook);
    }

    /// Detach the debugger, signalling termination to the controller.
    #[cfg(feature = "debug")]
    pub fn detach_debugger(&mut self) {
        self::debug::uninstall();
    }
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::pauses_and_resumes_at_breakpoint`
Expected: PASS — the spawned VM thread parks at line 2, the controller resumes it, interpret returns `Ok`.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-core/src/vm/mod.rs
git commit -m "feat(debug): breakpoint pause/resume via DebugSession (phase 1)"
```

---

## Task 3: Stack trace inspection at a breakpoint

Adds frame inspection: C shims to walk frames + a `StackTrace` command serviced inside the parked hook.

**Files:**
- Modify: `crates/wren-core/csrc/shim.h` + `shim.c` (frame shims)
- Modify: `crates/wren-core/src/vm/ffi.rs` (frame externs)
- Modify: `crates/wren-core/src/vm/debug.rs` (`FrameInfo`, `stack_trace`, `StackTrace` command, `collect_frames`)

**Interfaces:**
- Consumes: the paused command loop and channels from Task 2.
- Produces (C): `int shimDebugFrameCount(ObjFiber*)`; `int shimDebugFrameLine(ObjFiber*, int)`; `const char* shimDebugFrameName(ObjFiber*, int)`.
- Produces (Rust): `pub struct FrameInfo { pub name: String, pub line: i32 }`; `DebugSession::stack_trace(&self) -> Vec<FrameInfo>` (top frame first).

- [ ] **Step 1: Write the failing test**

Add to the `tests` module in `crates/wren-core/src/vm/debug.rs`:

```rust
    #[test]
    fn stack_trace_includes_caller_and_callee() {
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        // Line 3 (`var x = 1`) is inside Foo.bar().
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", src);
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace();
        assert!(frames.len() >= 2, "expected >=2 frames, got {frames:?}");
        assert_eq!(frames[0].line, 3, "top frame should be at the breakpoint line");
        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::stack_trace_includes_caller_and_callee`
Expected: FAIL to compile — `stack_trace` not found.

- [ ] **Step 3: Add the frame shims (C)**

In `crates/wren-core/csrc/shim.h`, under the Debug inspection section:

```c
// Number of active call frames in [fiber].
int shimDebugFrameCount(ObjFiber* fiber);

// Source line for frame [index]'s current instruction pointer, or -1.
int shimDebugFrameLine(ObjFiber* fiber, int index);

// Debug name of frame [index]'s function (never NULL; "" if unavailable).
const char* shimDebugFrameName(ObjFiber* fiber, int index);
```

In `crates/wren-core/csrc/shim.c`, under the Debug inspection section:

```c
int shimDebugFrameCount(ObjFiber* fiber)
{
    return fiber == NULL ? 0 : fiber->numFrames;
}

int shimDebugFrameLine(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return -1;
    CallFrame* frame = &fiber->frames[index];
    ObjFn* fn = frame->closure->fn;
    int offset = (int)(frame->ip - fn->code.data);
    if (offset < 0 || offset >= fn->code.count) return -1;
    return fn->debug->sourceLines.data[offset];
}

const char* shimDebugFrameName(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    const char* name = fiber->frames[index].closure->fn->debug->name;
    return name == NULL ? "" : name;
}
```

- [ ] **Step 4: Add the frame FFI declarations**

In `crates/wren-core/src/vm/ffi.rs`, inside the `#[cfg(feature = "debug")]` extern block:

```rust
    pub fn shimDebugFrameCount(fiber: *mut ObjFiber) -> c_int;
    pub fn shimDebugFrameLine(fiber: *mut ObjFiber, index: c_int) -> c_int;
    pub fn shimDebugFrameName(fiber: *mut ObjFiber, index: c_int) -> *const c_char;
```

(Confirm `c_char` is imported in `ffi.rs`; it is already used widely.)

- [ ] **Step 5: Add `FrameInfo`, the `StackTrace` command, and `collect_frames`**

In `crates/wren-core/src/vm/debug.rs`:

Add imports at the top:

```rust
use std::ffi::CStr;
```

Add the public type (near `DebugHook`):

```rust
/// One call-stack frame captured at a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    /// The function's debug name (may be empty).
    pub name: String,
    /// Source line of the frame's current instruction.
    pub line: i32,
}
```

Extend the command/event enums:

```rust
enum DebugCommand {
    StackTrace,
    Continue,
}

enum DebugEvent {
    Stopped { line: i32 },
    StackTrace(Vec<FrameInfo>),
    Terminated,
}
```

Add the controller method (in `impl DebugSession`, before `resume`):

```rust
    /// Request the current call stack (top frame first). Valid while stopped.
    pub fn stack_trace(&self) -> Vec<FrameInfo> {
        let _ = self.cmd_tx.send(DebugCommand::StackTrace);
        match self.event_rx.recv() {
            Ok(DebugEvent::StackTrace(frames)) => frames,
            _ => Vec::new(),
        }
    }
```

Service the command in the trampoline's loop:

```rust
        while let Ok(cmd) = hook.cmd_rx.recv() {
            match cmd {
                DebugCommand::StackTrace => {
                    let frames = collect_frames(fiber);
                    let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
                }
                DebugCommand::Continue => break,
            }
        }
```

Add the helper (free function, below the trampoline):

```rust
/// Snapshot all frames of `fiber`, top frame first. Must run on the VM thread.
fn collect_frames(fiber: *mut ObjFiber) -> Vec<FrameInfo> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    (0..count)
        .rev()
        .map(|i| {
            let line = unsafe { ffi::shimDebugFrameLine(fiber, i) };
            let name_ptr = unsafe { ffi::shimDebugFrameName(fiber, i) };
            let name = if name_ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            FrameInfo { name, line }
        })
        .collect()
}
```

- [ ] **Step 6: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::stack_trace_includes_caller_and_callee`
Expected: PASS — top frame at line 3, at least two frames (script + `bar`).

- [ ] **Step 7: Run all debug tests**

Run: `cargo test -p wren-core --features debug debug::`
Expected: all three debug unit tests PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/csrc/shim.c crates/wren-core/csrc/shim.h \
        crates/wren-core/src/vm/ffi.rs crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): stack-trace inspection at breakpoints (phase 1)"
```

---

## Task 4: Public integration test + docs

Locks the public API surface with an integration test that uses only re-exported items, and documents the feature.

**Files:**
- Modify: `crates/wren-core/src/vm/mod.rs` (re-export `DebugSession`, `FrameInfo`)
- Create: `crates/wren-core/tests/debug_phase1.rs`
- Modify: `README.md` (one-line note under crate overview or features)

**Interfaces:**
- Consumes: `vm::debug::{DebugSession, FrameInfo}`, `CWrenVm::{attach_debugger, detach_debugger}`.
- Produces: `wren_core::vm::{DebugSession, FrameInfo}` re-exports.

- [ ] **Step 1: Re-export the public debug types**

In `crates/wren-core/src/vm/mod.rs`, after `#[cfg(feature = "debug")] pub mod debug;`:

```rust
#[cfg(feature = "debug")]
pub use self::debug::{DebugSession, FrameInfo};
```

- [ ] **Step 2: Write the failing integration test**

Create `crates/wren-core/tests/debug_phase1.rs`:

```rust
//! Phase 1 debugger integration test. Only built with `--features debug`.
#![cfg(feature = "debug")]

use std::collections::HashSet;

use wren_core::vm::{CWrenVm, DebugSession};

#[test]
fn breakpoint_pause_stack_resume_via_public_api() {
    let (session, hook) = DebugSession::new(HashSet::from([2]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        result.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(2));
    let frames = session.stack_trace();
    assert!(!frames.is_empty());
    assert_eq!(frames[0].line, 2);
    session.resume();
    assert!(handle.join().unwrap());
}
```

(Confirm `CWrenVm` is exported from `wren_core::vm`; if the existing public path differs, match it — check how `examples/run.rs` imports `CWrenVm`.)

- [ ] **Step 3: Run the integration test to verify it passes**

Run: `cargo test -p wren-core --features debug --test debug_phase1`
Expected: PASS.

- [ ] **Step 4: Confirm the test is inert without the feature**

Run: `cargo test -p wren-core --test debug_phase1`
Expected: compiles to an empty test binary (0 tests) because of the crate-level `#![cfg(feature = "debug")]`.

- [ ] **Step 5: Add a documentation note**

In `README.md`, add a short note where features/crates are described:

```markdown
### Debugging (experimental)

`wren-core` has an optional `debug` feature that patches a debug hook into the
bundled C VM, enabling line breakpoints, pause/resume, and call-stack
inspection from Rust via `wren_core::vm::DebugSession`. Build with
`--features debug`. This is the foundation for a future DAP server (`wren-dap`).
```

- [ ] **Step 6: Final verification**

Run: `cargo test -p wren-core --features debug` (full suite with feature on)
Expected: existing tests plus the debug unit + integration tests all PASS.

Run: `cargo build` (workspace, feature off)
Expected: clean build, no debug code compiled.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm/mod.rs crates/wren-core/tests/debug_phase1.rs README.md
git commit -m "feat(debug): public DebugSession API + integration test + docs (phase 1)"
```

---

## Self-Review

**Spec coverage (Phase 1 scope from the design doc):**
- *C hook patch via build.rs string-replace* → Task 1, Step 2 (`patch_wren_vm_debug`, feature-gated).
- *`DEBUG_HOOK()` at the `DISPATCH` chokepoint, both variants* → Task 1, Step 2 (D3 replaces both `DEBUG_TRACE_INSTRUCTIONS();` sites).
- *`debug` cargo feature gating; zero cost by default* → Task 1 Steps 1/7, crate-level/`cfg` gates throughout, Task 4 Step 4.
- *Parked-in-hook threading model with channels* → Task 2 (trampoline blocks on `cmd_rx.recv()`).
- *One process-global trampoline, never uninstalled at C level* → Global Constraints + Task 2 `install`/`uninstall` (uninstall clears thread-local only).
- *Line breakpoints + continue* → Task 2.
- *Stack trace + line* → Task 3 (frame shims + `stack_trace`).
- *Prove pause/resume in a unit test, no DAP* → Tasks 2/3 unit tests + Task 4 integration test. No DAP code present.

Deferred to later phases (correctly absent here): stepping (over/into/out), local-variable names / `DebugInfo` registry, module-keyed breakpoints, exception-on-error, and the `wren-dap` crate.

**Placeholder scan:** No TBD/TODO/"handle edge cases"/"similar to" — every code step shows complete code and exact run commands with expected output.

**Type consistency:** `DebugSession`, `DebugHook`, `FrameInfo { name: String, line: i32 }`, `DebugCommand { StackTrace, Continue }`, `DebugEvent { Stopped{line}, StackTrace(Vec<FrameInfo>), Terminated }`, `install`/`uninstall`, `attach_debugger`/`detach_debugger`, and the C names `shimSetDebugHook`/`shimDebugCurrentLine`/`shimDebugFrameCount`/`shimDebugFrameLine`/`shimDebugFrameName` are used identically across tasks. `DebugEvent` and `DebugCommand` are introduced in Task 2 and extended (not renamed) in Task 3.
