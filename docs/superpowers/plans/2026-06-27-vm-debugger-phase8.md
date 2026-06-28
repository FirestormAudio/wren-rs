# VM Debugger Phase 8 — exception-on-error Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stop the debugger at a Wren runtime error before the fiber unwinds, gated by two DAP exception-breakpoint filters (all runtime errors / uncaught only), with full inspection of the failing frame.

**Architecture:** A second, gated C hook is spliced into the `RUNTIME_ERROR()` macro (after `STORE_FRAME()`, before `runtimeError(vm)`); it calls a Rust trampoline that consults a shared `ExceptionFilters` handle, classifies caught/uncaught via a read-only fiber-chain shim, and — when it should break — parks in the existing command loop sending `Stopped { reason: "exception" }`. All inspection (stack/scopes/variables/evaluate) and the event pump are reused from Phases 1–7. Surfaced over DAP with `exceptionBreakpointFilters` + an `exceptionInfo` request.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), C FFI to the bundled Wren VM (`ext/wren`, patched in `crates/wren-core/build.rs` + shims in `crates/wren-core/csrc/shim.c`), DAP over stdio.

## Global Constraints

- All debug runtime + C-patch code behind the `debug` cargo feature; feature-off builds stay **byte-identical** (the new C patch lives only inside `patch_wren_vm_debug`, already gated on `CARGO_FEATURE_DEBUG`).
- The error hook runs in the **parked-hook model**: the VM thread parks *inside* the hook, services inspection commands over the existing channel, and **never re-enters the interpreter** (no VM re-entry, no Wren execution).
- A C `Value` crosses the FFI only as an opaque `u64` handle, valid while parked, **never dereferenced in Rust**.
- Two filters: **`all`** (every runtime error) and **`uncaught`** (no `FIBER_TRY` in the caller chain); `uncaught` is the default-on filter. Both on → stop on every error (broader wins).
- Resume is the only forward action at an exception stop; a step command is treated as resume.
- No new dependencies. The C classification shim must use the **same `FIBER_TRY` chain condition** as the upstream `runtimeError`.
- Reuse existing types/helpers: `DebugEvent::Stopped { line, reason: &'static str }`, the event pump (`wait_event`), `Pause` as the mirror pattern for the new handle, `cstr(...)` + `ffi::shimDebugRenderValue` for rendering.

---

## File Structure

- `crates/wren-core/src/vm/debug.rs` — `ExceptionFilters` type, `DebugHook` fields (`exc_filters`, `error_value`), `new_with_handles` arity, `serve_commands` extraction, the error trampoline, `DebugCommand::ExceptionInfo`/`DebugEvent::ExceptionInfo`, `DebugSession::exception_info()`, install of the error trampoline.
- `crates/wren-core/src/vm/mod.rs` — re-export `ExceptionFilters` (gated).
- `crates/wren-core/build.rs` — `patch_wren_vm_debug` gains the error-hook global/setter/macro + the `RUNTIME_ERROR` splice.
- `crates/wren-core/csrc/shim.c` + `shim.h` — `shimDebugFiberError`, `shimDebugFiberErrorIsCaught`.
- `crates/wren-core/src/vm/ffi.rs` — extern decls for the new C symbols.
- `crates/wren-dap/src/server.rs` — capabilities, `setExceptionBreakpoints`, `exceptionInfo` routing, `ExceptionFilters` creation/threading.
- `crates/wren-dap/src/session.rs` — `DriverCommand::ExceptionInfo`, `spawn_driver`/`launch` thread `ExceptionFilters`.
- `crates/wren-dap/tests/dap_e2e.rs` + `crates/wren-dap/tests/fixtures/*.wren` — e2e tests + fixtures.
- `crates/wren-dap/README.md`, `editors/vscode/README.md` — docs.

---

## Task 1: `ExceptionFilters` handle + hook wiring (behavior-preserving)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-core/src/vm/mod.rs:38`
- Modify: `crates/wren-dap/src/session.rs:131` (one call-site update)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `Pause` (mirror pattern), the existing `new_with_handles(breakpoints, pause)`.
- Produces: `pub struct ExceptionFilters(Arc<Mutex<ExcFilterState>>)` with `new()`, `set(all: bool, uncaught: bool)`, `pub(crate) snapshot() -> (bool, bool)`, `Default`; a `DebugHook` field `exc_filters: ExceptionFilters`; `new_with_handles(breakpoints: Breakpoints, pause: Pause, exc_filters: ExceptionFilters)`; `new_with_breakpoints` unchanged in signature (delegates with `ExceptionFilters::new()`).

- [ ] **Step 1: Write the failing test**

Add to `crates/wren-core/src/vm/debug.rs` tests:

```rust
    #[test]
    fn exception_filters_snapshot_roundtrip() {
        let f = ExceptionFilters::new();
        assert_eq!(f.snapshot(), (false, false));
        f.set(true, false);
        assert_eq!(f.snapshot(), (true, false));
        let g = f.clone(); // shares the same state
        g.set(false, true);
        assert_eq!(f.snapshot(), (false, true));
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug --lib exception_filters_snapshot_roundtrip`
Expected: FAIL — `ExceptionFilters` undefined.

- [ ] **Step 3: Add `ExceptionFilters` (near `Pause` in debug.rs)**

```rust
/// State of the two DAP exception-breakpoint filters.
#[derive(Clone, Copy, Default)]
struct ExcFilterState {
    all: bool,
    uncaught: bool,
}

/// Shared, cloneable handle to the exception-breakpoint filters. The DAP reader
/// thread calls [`ExceptionFilters::set`]; the VM-thread error hook reads
/// [`ExceptionFilters::snapshot`]. Mirrors [`Pause`].
#[derive(Clone)]
pub struct ExceptionFilters(Arc<Mutex<ExcFilterState>>);

impl ExceptionFilters {
    /// Create a handle with both filters off.
    pub fn new() -> Self {
        ExceptionFilters(Arc::new(Mutex::new(ExcFilterState::default())))
    }
    /// Replace the filter state (DAP `setExceptionBreakpoints`).
    pub fn set(&self, all: bool, uncaught: bool) {
        *self.0.lock().unwrap() = ExcFilterState { all, uncaught };
    }
    /// Read `(all, uncaught)` (error hook, on the VM thread while not parked).
    pub(crate) fn snapshot(&self) -> (bool, bool) {
        let s = *self.0.lock().unwrap();
        (s.all, s.uncaught)
    }
}

impl Default for ExceptionFilters {
    fn default() -> Self {
        Self::new()
    }
}
```

(`Arc` and `Mutex` are already imported in debug.rs — `Breakpoints` uses `Arc<Mutex<…>>`.)

- [ ] **Step 4: Add the `exc_filters` field + thread it through the constructors**

Add to the `DebugHook` struct (after the `pause: Pause` field):

```rust
    /// Shared exception-breakpoint filters; read by the error hook.
    exc_filters: ExceptionFilters,
```

Change `new_with_breakpoints` and `new_with_handles`:

```rust
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
        Self::new_with_handles(breakpoints, Pause::new(), ExceptionFilters::new())
    }

    /// Full constructor: breakpoints + a [`Pause`] handle + [`ExceptionFilters`].
    pub fn new_with_handles(
        breakpoints: Breakpoints,
        pause: Pause,
        exc_filters: ExceptionFilters,
    ) -> (DebugSession, DebugHook) {
        let (cmd_tx, cmd_rx) = channel();
        let (event_tx, event_rx) = channel();
        (
            DebugSession { cmd_tx, event_rx },
            DebugHook {
                breakpoints,
                last_lines: Vec::new(),
                last_depth: 0,
                step: None,
                cmd_rx,
                event_tx,
                ref_table: HashMap::new(),
                next_ref: 1,
                warned_lines: HashSet::new(),
                pause,
                exc_filters,
            },
        )
    }
```

- [ ] **Step 5: Re-export + update the Phase 7 callers**

In `crates/wren-core/src/vm/mod.rs:38`, add `ExceptionFilters` to the gated re-export list:

```rust
pub use self::debug::{BreakpointSpec, Breakpoints, DebugSession, DebugStop, EvalOutcome, ExceptionFilters, FrameInfo, Pause, Scope, Variable};
```

In `crates/wren-dap/src/session.rs:131`, update the `launch` call (a fresh handle for now; Task 4 threads the shared one):

```rust
    let (session, hook) = DebugSession::new_with_handles(
        breakpoints.clone(),
        pause.clone(),
        wren_core::vm::ExceptionFilters::new(),
    );
```

Update the Phase 7 core test `pause_stops_at_next_line` (in debug.rs tests) which calls `new_with_handles(bps, pause.clone())` → add the third argument:

```rust
        let (session, hook) = DebugSession::new_with_handles(bps, pause.clone(), ExceptionFilters::new());
```

- [ ] **Step 6: Run the new test + regression**

Run: `cargo test -p wren-core --features debug --lib exception_filters_snapshot_roundtrip` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (esp. `pause_stops_at_next_line`)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS (launch still builds)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS; behavior unchanged (filters default off, nothing reads them yet).

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm crates/wren-dap/src/session.rs
git commit -m "feat(debug): ExceptionFilters handle + hook wiring (behavior-preserving)"
```

---

## Task 2: C error-hook patch + error trampoline + `exceptionInfo` (the `all` filter)

**Files:**
- Modify: `crates/wren-core/build.rs` (`patch_wren_vm_debug`)
- Modify: `crates/wren-core/csrc/shim.c`, `crates/wren-core/csrc/shim.h`
- Modify: `crates/wren-core/src/vm/ffi.rs`
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `ExceptionFilters::snapshot` (Task 1), the parked command loop, `cstr`, `ffi::shimDebugRenderValue`.
- Produces: C `shimSetDebugErrorHook` + `shimDebugFiberError`; Rust `debug_error_hook_trampoline`; `serve_commands(vm, fiber, hook, depth)` (extracted from the line hook); `DebugCommand::ExceptionInfo`; `DebugEvent::ExceptionInfo(String)`; `DebugHook.error_value: Option<u64>`; `DebugSession::exception_info() -> String`. This task implements the **`all`** filter only (stop on any runtime error when `all` is set); `uncaught` is completed in Task 3.

- [ ] **Step 1: Write the failing test**

Add to `crates/wren-core/src/vm/debug.rs` tests:

```rust
    #[test]
    fn uncaught_error_stops_with_exception_reason_when_all_filter_set() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // List subscript out of bounds is a deterministic runtime error.
        let src = "var a = [1, 2, 3]\na[10]\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(true, false); // `all`
        let (session, hook) =
            DebugSession::new_with_handles(bps, Pause::new(), filters.clone());
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // The first event is an exception stop.
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        // The error is inspectable: a non-empty stack and a rendered error message.
        assert!(!session.stack_trace().is_empty());
        let info = session.exception_info();
        assert!(info.contains("bounds"), "error message was: {info}");
        // Resume → the uncaught error terminates the program.
        session.resume();
        assert!(!handle.join().unwrap(), "uncaught error should fail interpret");
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug --lib uncaught_error_stops_with_exception_reason_when_all_filter_set`
Expected: FAIL — `exception_info` missing and no exception stop is produced (the program just terminates).

- [ ] **Step 3: C patch — error hook globals + macro splice (gated)**

In `crates/wren-core/build.rs`, inside `fn patch_wren_vm_debug(src: &str) -> String`, after the existing `D3` step (the `DEBUG_TRACE_INSTRUCTIONS(); DEBUG_HOOK();` replace) and before `d3` is returned, add the error-hook patches. Replace the final `d3` return with:

```rust
    // D4: error-hook globals + setter, inserted alongside the D1 globals (before
    // runInterpreter). A second insertion keeps the diff localized.
    let err_globals = "// [patched by build.rs] Error hook (enabled by `debug` feature).\n\
        typedef void (*WrenDebugErrorHookFn)(WrenVM* vm, ObjFiber* fiber);\n\
        static WrenDebugErrorHookFn wrenDebugErrorHook = NULL;\n\
        void shimSetDebugErrorHook(WrenDebugErrorHookFn fn) { wrenDebugErrorHook = fn; }\n\n";
    let anchor =
        "static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)";
    let d4 = d3.replacen(anchor, &format!("{err_globals}{anchor}"), 1);
    assert_ne!(d3.as_str(), d4.as_str(), "wren_vm.c error-hook globals anchor not found");

    // D5: define DEBUG_ERROR_HOOK next to DEBUG_HOOK (after the no-trace branch).
    let trace_anchor =
        "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)\n  #endif";
    let err_macro = format!(
        "{trace_anchor}\n\n  \
         // [patched by build.rs] Error hook fires at a runtime error, before unwind.\n  \
         #define DEBUG_ERROR_HOOK() do {{ if (wrenDebugErrorHook != NULL) {{ \
         wrenDebugErrorHook(vm, fiber); }} }} while (false)"
    );
    let d5 = d4.replacen(trace_anchor, &err_macro, 1);
    assert_ne!(d4.as_str(), d5.as_str(), "wren_vm.c DEBUG_ERROR_HOOK macro anchor not found");

    // D6: splice the hook call into RUNTIME_ERROR, after STORE_FRAME, before the
    // unwind. `runtimeError(vm);` appears only in the RUNTIME_ERROR macro body.
    let d6 = d5.replacen("runtimeError(vm);", "DEBUG_ERROR_HOOK(); runtimeError(vm);", 1);
    assert_ne!(d5.as_str(), d6.as_str(), "wren_vm.c RUNTIME_ERROR splice target not found");

    d6
```

(Note: the `DEBUG_ERROR_HOOK` macro is *defined* after the `RUNTIME_ERROR` macro definition but *expanded* only where `RUNTIME_ERROR()` is invoked later in the loop, so the ordering is valid C. STORE_FRAME already ran in the macro, so the hook must NOT call it again.)

- [ ] **Step 4: C shim — read the fiber's error value**

In `crates/wren-core/csrc/shim.c`, add (near the other `shimDebug*` functions):

```c
// Returns the current fiber's pending error Value as an opaque handle, or
// NULL_VAL if none. Read-only; valid only while the VM is parked.
uint64_t shimDebugFiberError(ObjFiber* fiber)
{
  return (uint64_t)fiber->error;
}
```

In `crates/wren-core/csrc/shim.h`, add the declaration alongside the other `shimDebug*` prototypes:

```c
uint64_t shimDebugFiberError(ObjFiber* fiber);
```

- [ ] **Step 5: FFI decls + install the error trampoline**

In `crates/wren-core/src/vm/ffi.rs`, add to the `extern "C"` block (near `shimSetDebugHook`):

```rust
    pub fn shimSetDebugErrorHook(hook: Option<extern "C" fn(*mut WrenVM, *mut ObjFiber)>);
    pub fn shimDebugFiberError(fiber: *mut ObjFiber) -> u64;
```

In `crates/wren-core/src/vm/debug.rs`, in `pub fn install(hook: DebugHook)` (after the existing `ffi::shimSetDebugHook(Some(debug_hook_trampoline));`), also install the error trampoline:

```rust
        ffi::shimSetDebugErrorHook(Some(debug_error_hook_trampoline));
```

- [ ] **Step 6: Extract `serve_commands` and add the error trampoline**

Add the `error_value` field to `DebugHook` (after `exc_filters`):

```rust
    /// The pending error Value handle while stopped at an exception (else None).
    error_value: Option<u64>,
```

Initialize it in `new_with_handles` (after `exc_filters,`):

```rust
                error_value: None,
```

Extract the parked command loop from `debug_hook_trampoline` (the `loop { match hook.cmd_rx.recv() { … } }` block) into a shared function, and add the `ExceptionInfo` arm:

```rust
/// Service inspection/step commands while parked at a stop. Returns when the
/// controller resumes (Continue / a step / channel close). `depth` is the
/// current call depth, used to seed step modes.
fn serve_commands(vm: *mut WrenVM, fiber: *mut ObjFiber, hook: &mut DebugHook, depth: usize) {
    loop {
        match hook.cmd_rx.recv() {
            Ok(DebugCommand::StackTrace) => {
                let frames = collect_frames(fiber);
                let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
            }
            Ok(DebugCommand::Scopes { frame_index }) => {
                let scopes = build_scopes(hook, frame_index);
                let _ = hook.event_tx.send(DebugEvent::Scopes(scopes));
            }
            Ok(DebugCommand::Variables { var_ref }) => {
                let vars = build_variables(vm, fiber, hook, var_ref);
                let _ = hook.event_tx.send(DebugEvent::Variables(vars));
            }
            Ok(DebugCommand::Evaluate { frame_index, expr }) => {
                let r = eval_expression(vm, fiber, hook, frame_index, &expr);
                let _ = hook.event_tx.send(DebugEvent::Evaluate(r));
            }
            Ok(DebugCommand::ExceptionInfo) => {
                let text = match hook.error_value {
                    Some(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, h) }),
                    None => "<no error>".to_string(),
                };
                let _ = hook.event_tx.send(DebugEvent::ExceptionInfo(text));
            }
            Ok(DebugCommand::StepOver) => {
                hook.step = Some(StepMode { kind: StepKind::Over, start_depth: depth });
                break;
            }
            Ok(DebugCommand::StepIn) => {
                hook.step = Some(StepMode { kind: StepKind::Into, start_depth: depth });
                break;
            }
            Ok(DebugCommand::StepOut) => {
                hook.step = Some(StepMode { kind: StepKind::Out, start_depth: depth });
                break;
            }
            Ok(DebugCommand::Continue) => break,
            Err(_) => break,
        }
    }
}
```

Replace the inline loop in `debug_hook_trampoline` (lines that currently read `loop { match hook.cmd_rx.recv() { … } }`) with:

```rust
        serve_commands(vm, fiber, hook, depth);
```

Add the error trampoline (next to `debug_hook_trampoline`):

```rust
/// Fires from the patched `RUNTIME_ERROR()` macro at a runtime error, before the
/// fiber unwinds. Decides whether to break (per the filters) and, if so, parks
/// exactly like a line stop. Reuses the same thread-local `HOOK`; the line hook
/// has already returned by the time an instruction errors, so the borrows never
/// nest.
extern "C" fn debug_error_hook_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        let (all, uncaught) = hook.exc_filters.snapshot();
        if !all && !uncaught {
            return; // exceptions disabled → propagate normally
        }
        // Task 2 implements `all`; `uncaught` classification is added in Task 3.
        if !all {
            return;
        }

        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        let depth = unsafe { ffi::shimDebugFrameCount(fiber) } as usize;

        // Reset the per-stop reference table (handles valid only this stop).
        hook.ref_table.clear();
        hook.next_ref = 1;
        hook.error_value = Some(unsafe { ffi::shimDebugFiberError(fiber) });

        let _ = hook.event_tx.send(DebugEvent::Stopped { line, reason: "exception" });
        serve_commands(vm, fiber, hook, depth);

        // Stepping at an exception stop is treated as resume; drop any step mode
        // so it can't leak into a caught fiber that keeps running.
        hook.step = None;
        hook.error_value = None;
    });
}
```

Add the command + event variants and the controller method:

```rust
// in enum DebugCommand:
    ExceptionInfo,
// in enum DebugEvent:
    ExceptionInfo(String),
```

```rust
    /// Rendered description of the error at an exception stop (else "<no error>").
    /// Valid while stopped.
    pub fn exception_info(&self) -> String {
        let _ = self.cmd_tx.send(DebugCommand::ExceptionInfo);
        match self.event_rx.recv() {
            Ok(DebugEvent::ExceptionInfo(s)) => s,
            _ => "<no error>".to_string(),
        }
    }
```

- [ ] **Step 7: Run the new test + regression**

Run: `cargo test -p wren-core --features debug --lib uncaught_error_stops_with_exception_reason_when_all_filter_set` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (line/step/pause/logpoint stops unaffected by the `serve_commands` extraction)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean, and confirm the C patch is gated (feature-off build does not contain `DEBUG_ERROR_HOOK`)
Expected: all PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/build.rs crates/wren-core/csrc crates/wren-core/src/vm
git commit -m "feat(debug): break at runtime errors (all filter) + exceptionInfo"
```

---

## Task 3: caught/uncaught classification (the `uncaught` filter)

**Files:**
- Modify: `crates/wren-core/csrc/shim.c`, `crates/wren-core/csrc/shim.h`
- Modify: `crates/wren-core/src/vm/ffi.rs`
- Modify: `crates/wren-core/src/vm/debug.rs` (the error trampoline)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: the error trampoline (Task 2), `ExceptionFilters::snapshot`.
- Produces: C `shimDebugFiberErrorIsCaught(fiber) -> int`; the trampoline's full stop decision: stop iff `all || (uncaught && !is_caught)`.

- [ ] **Step 1: Write the failing tests**

Add to `crates/wren-core/src/vm/debug.rs` tests:

```rust
    #[test]
    fn caught_error_does_not_stop_under_uncaught_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // The subscript error is caught by Fiber.try; the program then completes.
        let src = "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(false, true); // uncaught only
        let (session, hook) =
            DebugSession::new_with_handles(bps, Pause::new(), filters.clone());
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // No stop — the caught error is filtered out; program runs to completion.
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => { stops += 1; session.resume(); }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "caught error must not stop under uncaught filter");
        assert!(handle.join().unwrap(), "caught error: program should succeed");
    }

    #[test]
    fn caught_error_stops_under_all_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(true, false); // all
        let (session, hook) =
            DebugSession::new_with_handles(bps, Pause::new(), filters.clone());
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        session.resume();
        // Drain to termination; the caught error means the program still succeeds.
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => session.resume(),
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-core --features debug --lib caught_error`
Expected: `caught_error_does_not_stop_under_uncaught_filter` FAILS — `uncaught` is not yet implemented, so it never stops, but the test that should pass for the WRONG reason... it actually passes trivially today (Task 2 returns early when `!all`). To make it a real gate, also confirm `caught_error_stops_under_all_filter` FAILS today (it does NOT — Task 2 already stops on `all`). So the genuinely-failing gate is the next test (uncaught must stop on a truly-uncaught error):

```rust
    #[test]
    fn uncaught_error_stops_under_uncaught_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "var a = [1, 2, 3]\na[10]\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(false, true); // uncaught only
        let (session, hook) =
            DebugSession::new_with_handles(bps, Pause::new(), filters.clone());
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        session.resume();
        assert!(!handle.join().unwrap());
    }
```

Run: `cargo test -p wren-core --features debug --lib uncaught_error_stops_under_uncaught_filter`
Expected: FAIL — with `all` off the Task 2 trampoline returns early, so no stop is produced.

- [ ] **Step 3: C classification shim**

In `crates/wren-core/csrc/shim.c`, add:

```c
// Returns 1 if the current error would be caught by a `Fiber.try` somewhere in
// the caller chain (any fiber in FIBER_TRY state), 0 otherwise. Replicates the
// chain walk in runtimeError(). Read-only; valid only while parked.
int shimDebugFiberErrorIsCaught(ObjFiber* fiber)
{
  ObjFiber* current = fiber;
  while (current != NULL)
  {
    if (current->state == FIBER_TRY) return 1;
    current = current->caller;
  }
  return 0;
}
```

In `crates/wren-core/csrc/shim.h`, add:

```c
int shimDebugFiberErrorIsCaught(ObjFiber* fiber);
```

- [ ] **Step 4: FFI decl + complete the stop decision**

In `crates/wren-core/src/vm/ffi.rs`, add to the `extern "C"` block:

```rust
    pub fn shimDebugFiberErrorIsCaught(fiber: *mut ObjFiber) -> c_int;
```

In `crates/wren-core/src/vm/debug.rs`, in `debug_error_hook_trampoline`, replace the Task 2 placeholder:

```rust
        // Task 2 implements `all`; `uncaught` classification is added in Task 3.
        if !all {
            return;
        }
```

with the full decision:

```rust
        let should_stop = if all {
            true // `all` breaks on every runtime error
        } else {
            // `uncaught` only: break iff no Fiber.try would catch it.
            let caught = unsafe { ffi::shimDebugFiberErrorIsCaught(fiber) } != 0;
            !caught
        };
        if !should_stop {
            return;
        }
```

- [ ] **Step 5: Run the tests + regression**

Run: `cargo test -p wren-core --features debug --lib uncaught_error_stops_under_uncaught_filter` → PASS
Run: `cargo test -p wren-core --features debug --lib caught_error` → both PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS — `uncaught` filter is selective; `all` still breaks on caught errors.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/csrc crates/wren-core/src/vm
git commit -m "feat(debug): caught/uncaught classification (uncaught filter)"
```

---

## Task 4: DAP wiring — capabilities, setExceptionBreakpoints, exceptionInfo + e2e + docs

**Files:**
- Modify: `crates/wren-dap/src/server.rs`
- Modify: `crates/wren-dap/src/session.rs`
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Create: `crates/wren-dap/tests/fixtures/error_uncaught.wren`, `crates/wren-dap/tests/fixtures/error_caught.wren`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`

**Interfaces:**
- Consumes: `wren_core::vm::ExceptionFilters`, `DebugSession::exception_info`, the event pump (`reason: "exception"` already flows through `run_until_stop`).
- Produces: capabilities `supportsExceptionInfoRequest` + `exceptionBreakpointFilters`; `setExceptionBreakpoints` (reader thread) updating the shared filters; `DriverCommand::ExceptionInfo { request }` + driver arm; `ExceptionFilters` threaded through `spawn_driver`/`launch`.

- [ ] **Step 1: Write the failing e2e tests**

Create `crates/wren-dap/tests/fixtures/error_uncaught.wren`:

```wren
var a = [1, 2, 3]
a[10]
```

Create `crates/wren-dap/tests/fixtures/error_caught.wren`:

```wren
var f = Fiber.new {
  var a = [1]
  a[9]
}
f.try()
System.print("recovered")
```

Add to `crates/wren-dap/tests/dap_e2e.rs` (mirroring the existing helper/harness style — `setExceptionBreakpoints` with `["uncaught"]`, then launch, expect a `stopped(exception)` + an `exceptionInfo` response; and the caught fixture under `uncaught` produces no stop):

```rust
#[test]
fn exception_uncaught_stops_and_reports_info() {
    let mut h = Harness::start();
    h.initialize();
    // Capability advertised.
    assert!(h.last_capabilities()["exceptionBreakpointFilters"].is_array());
    assert_eq!(h.last_capabilities()["supportsExceptionInfoRequest"], true);

    h.set_exception_breakpoints(&["uncaught"]);
    h.launch_fixture("error_uncaught.wren");

    let stopped = h.wait_for_event("stopped");
    assert_eq!(stopped["body"]["reason"], "exception");

    let info = h.request("exceptionInfo", json!({ "threadId": 1 }));
    let desc = info["body"]["description"].as_str().unwrap_or("");
    assert!(desc.contains("bounds"), "exceptionInfo description: {desc}");

    h.request("continue", json!({ "threadId": 1 }));
    h.wait_for_event("terminated");
}

#[test]
fn exception_caught_does_not_stop_under_uncaught_filter() {
    let mut h = Harness::start();
    h.initialize();
    h.set_exception_breakpoints(&["uncaught"]);
    h.launch_fixture("error_caught.wren");
    // No exception stop; the program completes (recovered) and terminates.
    h.assert_no_stopped_before_terminated();
}
```

(Implement `set_exception_breakpoints`, `last_capabilities`, and `assert_no_stopped_before_terminated` as thin additions to the existing test harness, matching how `set_breakpoints`/`launch_fixture`/`wait_for_event` already work. If the harness lacks a generic `request` returning the response, add one mirroring the existing request helpers.)

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-dap --test dap_e2e exception_`
Expected: FAIL — `setExceptionBreakpoints`/`exceptionInfo` not handled; no `exceptionBreakpointFilters` capability.

- [ ] **Step 3: Capabilities**

In `crates/wren-dap/src/server.rs`, in the `"initialize"` response body, add the two capabilities:

```rust
                write(&writer, &response_with_seq(&seq, &message, json!({
                    "supportsConfigurationDoneRequest": true,
                    "supportsEvaluateForHovers": true,
                    "supportsConditionalBreakpoints": true,
                    "supportsLogPoints": true,
                    "supportsExceptionInfoRequest": true,
                    "exceptionBreakpointFilters": [
                        { "filter": "all", "label": "All Runtime Errors", "default": false },
                        { "filter": "uncaught", "label": "Uncaught Errors", "default": true }
                    ]
                })));
```

- [ ] **Step 4: Create + thread the `ExceptionFilters` handle**

In `crates/wren-dap/src/server.rs` `run()`, create the handle next to `pause` and pass a clone into `spawn_driver`:

```rust
    let exc_filters = wren_core::vm::ExceptionFilters::new();
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone(), pause.clone(), exc_filters.clone());
```

In `crates/wren-dap/src/session.rs`, extend `spawn_driver` and `launch` to take the filters and pass them to `new_with_handles`:

```rust
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints, pause: Pause, exc_filters: ExceptionFilters) -> Sender<DriverCommand> {
    // …capture exc_filters in the thread closure…
    //   DriverCommand::Launch { program } => {
    //       session = Some(launch(&writer, &seq, &breakpoints, &pause, &exc_filters, &program));
    //       …
}

fn launch(writer: &Writer, seq: &Arc<Seq>, breakpoints: &Breakpoints, pause: &Pause, exc_filters: &ExceptionFilters, program: &str) -> DebugSession {
    // …
    let (session, hook) = DebugSession::new_with_handles(breakpoints.clone(), pause.clone(), exc_filters.clone());
    // …
}
```

(Import `ExceptionFilters` in session.rs alongside `Pause`/`Breakpoints`. Remove the throwaway `ExceptionFilters::new()` introduced in Task 1 Step 5 — `launch` now receives the shared handle.)

- [ ] **Step 5: `setExceptionBreakpoints` (reader thread) + `exceptionInfo` routing**

In `crates/wren-dap/src/server.rs`, add request arms (reader thread, like `setBreakpoints`/`pause`):

```rust
            "setExceptionBreakpoints" => {
                let filters = message["arguments"]["filters"].as_array().cloned().unwrap_or_default();
                let has = |name: &str| filters.iter().any(|f| f.as_str() == Some(name));
                exc_filters.set(has("all"), has("uncaught"));
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
            "exceptionInfo" => {
                let _ = driver.send(DriverCommand::ExceptionInfo { request: message.clone() });
            }
```

In `crates/wren-dap/src/session.rs`, add the `DriverCommand::ExceptionInfo { request: Value }` variant and its arm (mirror the `StackTrace` arm — service it from the parked session):

```rust
                DriverCommand::ExceptionInfo { request } => {
                    let desc = session.as_ref().map(|s| s.exception_info()).unwrap_or_else(|| "<no error>".to_string());
                    write(&writer, &response_with_seq(&seq, &request, json!({
                        "exceptionId": "RuntimeError",
                        "description": desc,
                        "breakMode": "always",
                        "details": { "message": desc }
                    })));
                }
```

- [ ] **Step 6: Run the e2e + full suites**

Run: `cargo test -p wren-dap --test dap_e2e` → all PASS (incl. the two new exception tests)
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS
Run: `cargo test --workspace` (feature off) → 0 failures
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 7: Docs**

Update `crates/wren-dap/README.md` and `editors/vscode/README.md`: the debugger can **break on runtime errors**, with two filters — **All Runtime Errors** and **Uncaught Errors** (default) — selectable in the editor's Breakpoints panel; at an exception stop you can inspect the failing frame (stack, variables, evaluate) and the error message (`exceptionInfo`); resume lets the error propagate (caught by a `Fiber.try`, or it terminates the program). Note: `hitCondition` and function/data breakpoints remain unsupported.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md crates/wren-dap/tests
git commit -m "feat(dap): exception breakpoints (all/uncaught) + exceptionInfo"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — C error-hook patch* → Task 2 (Step 3: D4/D5/D6 build.rs splice).
- *Component 1 — classification + error-value shims* → `shimDebugFiberError` (Task 2 Step 4) + `shimDebugFiberErrorIsCaught` (Task 3 Step 3).
- *Component 2 — Rust error-hook + filter state* → `ExceptionFilters` (Task 1) + the trampoline (Task 2 Step 6, completed Task 3 Step 4) + `serve_commands`/`error_value`/`exception_info` (Task 2).
- *Component 3 — DAP wiring* → Task 4 (capabilities, `setExceptionBreakpoints`, `exceptionInfo`, threading).
- *Resume semantics (step = resume)* → Task 2 (`hook.step = None` after the exception serve).
- *Error handling (filters off → no overhead; no-error → "<no error>")* → Task 2 (early return; `error_value` None branch).
- *Testing (core unit, e2e, regression byte-identical off)* → Tasks 1–4.
- *Deferred (hitCondition, fix-and-continue, multi-fiber)* → not built.

**Placeholder scan:** No TBD/TODO. Task 1 is a behavior-preserving wiring task; its test (`exception_filters_snapshot_roundtrip`) is a real unit test of the new type, and the full suite is the regression gate. Task 3 Step 2 notes that two of its three tests pass trivially under the Task 2 baseline and names `uncaught_error_stops_under_uncaught_filter` as the genuine red-first gate (the other two lock in selectivity once classification lands).

**Type consistency:** `ExceptionFilters` (`new`/`set(all,uncaught)`/`snapshot()->(bool,bool)`), `new_with_handles(breakpoints, pause, exc_filters)`, `DebugHook.{exc_filters, error_value}`, `DebugCommand::ExceptionInfo`, `DebugEvent::ExceptionInfo(String)`, `DebugSession::exception_info()`, `serve_commands(vm, fiber, hook, depth)`, C `shimSetDebugErrorHook`/`shimDebugFiberError`/`shimDebugFiberErrorIsCaught`, FFI decls matching, `DriverCommand::ExceptionInfo { request }` are used consistently across tasks. The error trampoline signature `extern "C" fn(*mut WrenVM, *mut ObjFiber)` matches the C typedef `void (*)(WrenVM*, ObjFiber*)` and the `shimSetDebugErrorHook` FFI decl.

**Ordering:** Task 1 adds the filter handle + wiring (behavior-preserving, all callers updated so the build stays green); Task 2 lands the C patch + trampoline + `exceptionInfo` with the `all` filter (end-to-end, independently testable); Task 3 adds classification to complete `uncaught`; Task 4 exposes everything over DAP with e2e + docs. Each task ends green and independently reviewable.
