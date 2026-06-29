# VM Debugger Phase 10 — fibers as threads Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Present each live Wren fiber (the current one + its suspended caller chain) as a DAP thread, with per-fiber stackTrace / scopes / variables / evaluate.

**Architecture:** At each stop the hook enumerates the current fiber + its `->caller` chain into a per-stop list (thread id = position+1, current = 1) and a per-stop frameId→`(fiber, frame)` table. The fiber-taking read shims already accept any fiber pointer, so inspection just selects the resolved fiber; var_ref targets carry the fiber so a caller frame's locals resolve later. No C VM patch — one read-only shim plus Rust/DAP changes.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), C FFI shim (`crates/wren-core/csrc/shim.c`), DAP over stdio.

## Global Constraints

- **No `build.rs`/`wren_vm.c` patch** — only the always-compiled `shimDebugFiberCaller` shim + Rust/DAP changes; feature-off builds stay byte-identical (the shim is an unused C function when `debug` is off; all callers are debug-gated Rust).
- All debug runtime code stays behind the `debug` feature.
- The hook runs in the parked-hook model on the VM thread; fiber pointers are read only while parked, never dereferenced in Rust, and reset each stop.
- **Backward-compatible:** the current fiber is always thread id 1; single-fiber programs see exactly one thread; the `stopped` event keeps `threadId: 1`; `continue`/`next`/`stepIn`/`stepOut`/`pause` stay global (threadId ignored). Client thread/frame ids are resolved through per-stop tables — never cast to raw pointers; a bad id yields an empty result, not a crash.
- No new dependencies.

---

## File Structure

- `crates/wren-core/csrc/shim.c` + `shim.h` — `shimDebugFiberCaller` (new).
- `crates/wren-core/src/vm/ffi.rs` — extern decl for the shim.
- `crates/wren-core/src/vm/debug.rs` — per-stop `threads`/`frame_table` fields, `reset_stop_state` helper, `ThreadInfo`, `FrameInfo.id`, fiber-carrying `RefTarget`, fiber-parameterized commands/methods, the two stop-site edits.
- `crates/wren-core/src/vm/mod.rs` — re-export `ThreadInfo` (gated).
- `crates/wren-dap/src/session.rs` — `DriverCommand::Threads`, the driver arms for threads/stackTrace/scopes/evaluate.
- `crates/wren-dap/src/server.rs` — `threads` routes to the driver; `stackTrace`/`scopes`/`evaluate` pass the ids.
- `crates/wren-dap/tests/dap_e2e.rs` + `crates/wren-dap/tests/fixtures/*.wren` — e2e + fixture.
- `crates/wren-dap/README.md`, `editors/vscode/README.md` — docs.

---

## Task 1: fiber-walk shim + per-stop enumeration + `threads()`

**Files:**
- Modify: `crates/wren-core/csrc/shim.c`, `crates/wren-core/csrc/shim.h`, `crates/wren-core/src/vm/ffi.rs`
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-core/src/vm/mod.rs`
- Modify: `crates/wren-dap/src/session.rs`, `crates/wren-dap/src/server.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: C `shimDebugFiberCaller(ObjFiber*) -> ObjFiber*`; `DebugHook.threads: Vec<u64>`; `fn reset_stop_state(hook: &mut DebugHook, fiber: *mut ObjFiber)`; `pub struct ThreadInfo { pub id: i64, pub name: String }`; `DebugCommand::Threads`; `DebugEvent::Threads(Vec<ThreadInfo>)`; `DebugSession::threads() -> Vec<ThreadInfo>`; `DriverCommand::Threads { request: Value }`.

- [ ] **Step 1: Write the failing tests**

```rust
    #[test]
    fn threads_lists_current_and_caller_fibers() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // worker.call() runs the worker fiber with main as its caller; the
        // breakpoint on line 3 stops inside the worker.
        let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let threads = session.threads();
        assert_eq!(threads.len(), 2, "current worker (id 1) + caller main (id 2)");
        assert_eq!(threads[0].id, 1);
        assert_eq!(threads[1].id, 2);
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn threads_single_fiber_returns_one() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let threads = session.threads();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id, 1);
        session.resume();
        handle.join().unwrap();
    }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-core --features debug --lib threads_lists_current_and_caller_fibers`
Expected: FAIL — `DebugSession::threads` missing.

- [ ] **Step 3: Add the C shim**

In `crates/wren-core/csrc/shim.c`, add near `shimDebugFiberErrorIsCaught`:

```c
// The caller fiber of `fiber` (the fiber suspended waiting on it), or NULL.
// Read-only; valid only while the VM is parked.
ObjFiber* shimDebugFiberCaller(ObjFiber* fiber)
{
    if (fiber == NULL) return NULL;
    return fiber->caller;
}
```

In `crates/wren-core/csrc/shim.h`, add the prototype near `shimDebugFiberError`:

```c
ObjFiber* shimDebugFiberCaller(ObjFiber* fiber);
```

In `crates/wren-core/src/vm/ffi.rs`, add to the `extern "C"` block near `shimDebugFiberError`:

```rust
    pub fn shimDebugFiberCaller(fiber: *mut ObjFiber) -> *mut ObjFiber;
```

- [ ] **Step 4: Add `ThreadInfo`, the `threads` field, and `reset_stop_state`**

In `crates/wren-core/src/vm/debug.rs`, add the public type (near `FrameInfo`):

```rust
/// One DAP "thread" — a live Wren fiber (current or a suspended caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: i64,
    pub name: String,
}
```

Add the field to `DebugHook` (after `next_ref`):

```rust
    /// Per-stop enumeration of the current fiber + its caller chain.
    /// Thread id = index + 1 (the current fiber is always id 1). Reset each stop.
    threads: Vec<u64>,
```

Initialize it in `new_with_handles` (after `next_ref: 1,`):

```rust
                threads: Vec::new(),
```

Add the helper (near `alloc_ref`):

```rust
/// Reset all per-stop inspection state and enumerate the fiber list.
/// Called at the start of every stop (line hook and error hook).
fn reset_stop_state(hook: &mut DebugHook, fiber: *mut ObjFiber) {
    hook.ref_table.clear();
    hook.next_ref = 1;
    hook.threads.clear();
    let mut f = fiber;
    let mut guard = 0;
    while !f.is_null() && guard < 1024 {
        hook.threads.push(f as u64);
        f = unsafe { ffi::shimDebugFiberCaller(f) };
        guard += 1;
    }
}
```

- [ ] **Step 5: Call `reset_stop_state` at both stop sites**

In `debug_hook_trampoline` (the line hook), replace:

```rust
        // Reset the variablesReference table — handles are only valid for this stop.
        hook.ref_table.clear();
        hook.next_ref = 1;
```

with:

```rust
        // Reset per-stop inspection state (ref table + fiber enumeration).
        reset_stop_state(hook, fiber);
```

In `debug_error_hook_trampoline` (the error hook), replace:

```rust
        // Reset the per-stop reference table (handles valid only this stop).
        hook.ref_table.clear();
        hook.next_ref = 1;
```

with:

```rust
        // Reset per-stop inspection state (ref table + fiber enumeration).
        reset_stop_state(hook, fiber);
```

- [ ] **Step 6: Add the `Threads` command/event + `threads()` method + serve arm**

Add to `enum DebugCommand`:

```rust
    Threads,
```

Add to `enum DebugEvent`:

```rust
    Threads(Vec<ThreadInfo>),
```

Add the controller method to `impl DebugSession` (near `stack_trace`):

```rust
    /// The live fibers as DAP threads (current + caller chain). Valid while stopped.
    pub fn threads(&self) -> Vec<ThreadInfo> {
        let _ = self.cmd_tx.send(DebugCommand::Threads);
        match self.event_rx.recv() {
            Ok(DebugEvent::Threads(t)) => t,
            _ => Vec::new(),
        }
    }
```

Add the arm to `serve_commands` (next to the `StackTrace` arm):

```rust
            Ok(DebugCommand::Threads) => {
                let threads: Vec<ThreadInfo> = (0..hook.threads.len())
                    .map(|i| ThreadInfo { id: (i + 1) as i64, name: format!("fiber {}", i + 1) })
                    .collect();
                let _ = hook.event_tx.send(DebugEvent::Threads(threads));
            }
```

Re-export `ThreadInfo` in `crates/wren-core/src/vm/mod.rs` (add to the gated `pub use self::debug::{…}` list):

```rust
pub use self::debug::{BreakpointSpec, Breakpoints, DebugSession, DebugStop, EvalOutcome, ExceptionFilters, FrameInfo, Pause, Scope, ThreadInfo, Variable};
```

(Keep the existing names exactly as they are in that line — `ModuleRegistry` is a `wren-dap` type and is NOT in this list — just insert `ThreadInfo`. Verify the exact existing list before editing.)

- [ ] **Step 7: Route the DAP `threads` request to the driver**

In `crates/wren-dap/src/session.rs`, add a `DriverCommand::Threads { request: Value }` variant and its arm (mirror the `StackTrace` arm — service from the parked session, fall back to a single "main" thread when not stopped):

```rust
                DriverCommand::Threads { request } => {
                    let threads = session.as_ref().map(|s| s.threads()).unwrap_or_default();
                    let arr: Vec<Value> = if threads.is_empty() {
                        vec![json!({ "id": 1, "name": "main" })]
                    } else {
                        threads.iter().map(|t| json!({ "id": t.id, "name": t.name })).collect()
                    };
                    write(&writer, &response_with_seq(&seq, &request, json!({ "threads": arr })));
                }
```

In `crates/wren-dap/src/server.rs`, replace the hardcoded `"threads"` arm:

```rust
            "threads" => {
                let _ = driver.send(DriverCommand::Threads { request: message.clone() });
            }
```

- [ ] **Step 8: Run the tests + regression**

Run: `cargo test -p wren-core --features debug --lib threads_lists_current_and_caller_fibers` → PASS
Run: `cargo test -p wren-core --features debug --lib threads_single_fiber_returns_one` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS (the `threads` request now round-trips through the driver; the `initialize_threads_disconnect` test still sees `id 1`)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 9: Commit**

```bash
git add crates/wren-core crates/wren-dap/src
git commit -m "feat(debug): enumerate fibers as threads (shimDebugFiberCaller + threads())"
```

---

## Task 2: `RefTarget` carries the fiber (behavior-preserving refactor)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests (existing suite is the gate)

**Interfaces:**
- Consumes: `DebugHook.threads` (Task 1).
- Produces: `RefTarget::Locals { fiber: u64, frame: i32 }` / `Module { fiber: u64, frame: i32 }`; `build_scopes(hook: &mut DebugHook, fiber: u64, frame: i32)`; `build_variables` resolves locals/module against the stored fiber.

- [ ] **Step 1: Add a regression test for current-fiber scopes**

```rust
    #[test]
    fn scopes_still_read_current_fiber_locals() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\nSystem.print(a)\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let scopes = session.scopes(0);
        let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
        let vars = session.variables(module_ref);
        assert!(vars.iter().any(|v| v.name == "a"));
        session.resume();
        handle.join().unwrap();
    }
```

(This passes today; it is the behavior-preservation guard for the refactor.)

- [ ] **Step 2: Run to verify it passes pre-refactor**

Run: `cargo test -p wren-core --features debug --lib scopes_still_read_current_fiber_locals`
Expected: PASS (baseline).

- [ ] **Step 3: Rework `RefTarget` + `Target` to carry the fiber**

Change `enum RefTarget`:

```rust
enum RefTarget {
    Locals { fiber: u64, frame: i32 },
    Module { fiber: u64, frame: i32 },
    Object { value: u64 },
}
```

Change the internal `enum Target` (used by `build_variables`):

```rust
enum Target {
    Locals(u64, i32),
    Module(u64, i32),
    Object(u64),
}
```

- [ ] **Step 4: Update `build_scopes` to take the fiber**

```rust
fn build_scopes(hook: &mut DebugHook, fiber: u64, frame: i32) -> Vec<Scope> {
    vec![
        Scope {
            name: "Locals".into(),
            var_ref: alloc_ref(hook, RefTarget::Locals { fiber, frame }),
        },
        Scope {
            name: "Module".into(),
            var_ref: alloc_ref(hook, RefTarget::Module { fiber, frame }),
        },
    ]
}
```

- [ ] **Step 5: Update `build_variables` to resolve against the stored fiber**

```rust
fn build_variables(vm: *mut WrenVM, hook: &mut DebugHook, var_ref: i64) -> Vec<Variable> {
    // Copy the target out so the borrow on hook.ref_table ends here.
    let target = match hook.ref_table.get(&var_ref) {
        Some(RefTarget::Locals { fiber, frame }) => Target::Locals(*fiber, *frame),
        Some(RefTarget::Module { fiber, frame }) => Target::Module(*fiber, *frame),
        Some(RefTarget::Object { value }) => Target::Object(*value),
        None => return Vec::new(),
    };
    match target {
        Target::Locals(fiber, frame) => locals_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Module(fiber, frame) => module_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Object(value) => object_children(vm, hook, value),
    }
}
```

(The old `fiber: *mut ObjFiber` parameter is removed — the fiber now comes from the ref target.)

- [ ] **Step 6: Update the call sites in `serve_commands`**

The `Scopes` arm passes the current fiber (this stays current-fiber until Task 3 wires frame ids):

```rust
            Ok(DebugCommand::Scopes { frame_index }) => {
                let scopes = build_scopes(hook, fiber as u64, frame_index);
                let _ = hook.event_tx.send(DebugEvent::Scopes(scopes));
            }
            Ok(DebugCommand::Variables { var_ref }) => {
                let vars = build_variables(vm, hook, var_ref);
                let _ = hook.event_tx.send(DebugEvent::Variables(vars));
            }
```

- [ ] **Step 7: Run the suite**

Run: `cargo test -p wren-core --features debug --lib scopes_still_read_current_fiber_locals` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (the refactor is behavior-preserving; existing scopes/variables/evaluate tests cover it)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs
git commit -m "refactor(debug): var_ref targets carry their fiber (no behavior change)"
```

---

## Task 3: frame table + fiber-parameterized stackTrace / scopes / evaluate

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-dap/src/session.rs` (driver arms pass the ids)
- Modify: `crates/wren-dap/src/server.rs` (scopes/evaluate read frameId; stackTrace reads threadId)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `DebugHook.threads` (Task 1), fiber-carrying refs (Task 2).
- Produces: `DebugHook.frame_table: HashMap<i64,(u64,i32)>` + `next_frame_id: i64`; `FrameInfo.id: i64`; `DebugCommand::StackTrace { thread_id: i64 }` / `Scopes { frame_id: i64 }` / `Evaluate { frame_id: i64, expr: String }`; `DebugSession::stack_trace(thread_id: i64)` / `scopes(frame_id: i64)` / `evaluate(frame_id: i64, expr: &str)`.

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn caller_fiber_stack_and_locals_are_inspectable() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        // Thread 1 = worker (current), thread 2 = main (caller).
        let worker_frames = session.stack_trace(1);
        assert!(!worker_frames.is_empty());
        let main_frames = session.stack_trace(2);
        assert!(!main_frames.is_empty(), "caller fiber must have frames");
        // The caller (main) is suspended at the `worker.call()` line (5).
        assert_eq!(main_frames[0].line, 5);
        // Inspect the caller's Module scope — it holds `worker`.
        let main_top = main_frames[0].id;
        let scopes = session.scopes(main_top);
        let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
        let vars = session.variables(module_ref);
        assert!(vars.iter().any(|v| v.name == "worker"), "caller's module var visible");
        session.resume();
        handle.join().unwrap();
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug --lib caller_fiber_stack_and_locals_are_inspectable`
Expected: FAIL — `stack_trace` takes no args; no frame ids.

- [ ] **Step 3: Add the frame table + `FrameInfo.id`**

Add fields to `DebugHook` (after `threads`):

```rust
    /// Per-stop map of DAP frameId -> (fiber pointer, frame index). Reset each stop.
    frame_table: HashMap<i64, (u64, i32)>,
    next_frame_id: i64,
```

Initialize in `new_with_handles` (after `threads: Vec::new(),`):

```rust
                frame_table: HashMap::new(),
                next_frame_id: 0,
```

Extend `reset_stop_state` (after the threads enumeration):

```rust
    hook.frame_table.clear();
    hook.next_frame_id = 0;
```

Add `id` to `FrameInfo`:

```rust
pub struct FrameInfo {
    pub name: String,
    pub line: i32,
    pub module: String,
    /// DAP frame id, assigned per stop by stack_trace; resolves to (fiber, frame).
    pub id: i64,
}
```

In `collect_frames`, set `id: 0` in the `FrameInfo { … }` literal (it is assigned in the StackTrace arm):

```rust
            FrameInfo { name, line, module, id: 0 }
```

Add two helpers near `reset_stop_state`:

```rust
/// Resolve a DAP thread id (1-based) to its fiber pointer.
fn thread_fiber(hook: &DebugHook, thread_id: i64) -> Option<u64> {
    if thread_id < 1 { return None; }
    hook.threads.get((thread_id - 1) as usize).copied()
}

/// Allocate a frameId for (fiber, frame) and remember it for this stop.
fn alloc_frame_id(hook: &mut DebugHook, fiber: u64, frame: i32) -> i64 {
    let id = hook.next_frame_id;
    hook.next_frame_id += 1;
    hook.frame_table.insert(id, (fiber, frame));
    id
}
```

- [ ] **Step 4: Make the commands fiber-parameterized**

Change the `DebugCommand` variants:

```rust
    StackTrace { thread_id: i64 },
    Scopes { frame_id: i64 },
    Evaluate { frame_id: i64, expr: String },
```

Update the `serve_commands` arms:

```rust
            Ok(DebugCommand::StackTrace { thread_id }) => {
                let frames = match thread_fiber(hook, thread_id) {
                    Some(fp) => {
                        let mut frames = collect_frames(fp as *mut ObjFiber);
                        for (i, fr) in frames.iter_mut().enumerate() {
                            fr.id = alloc_frame_id(hook, fp, i as i32);
                        }
                        frames
                    }
                    None => Vec::new(),
                };
                let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
            }
            Ok(DebugCommand::Scopes { frame_id }) => {
                let scopes = match hook.frame_table.get(&frame_id).copied() {
                    Some((fp, frame)) => build_scopes(hook, fp, frame),
                    None => Vec::new(),
                };
                let _ = hook.event_tx.send(DebugEvent::Scopes(scopes));
            }
            Ok(DebugCommand::Evaluate { frame_id, expr }) => {
                let r = match hook.frame_table.get(&frame_id).copied() {
                    Some((fp, frame)) => eval_expression(vm, fp as *mut ObjFiber, hook, frame, &expr),
                    None => Err("unknown frame".to_string()),
                };
                let _ = hook.event_tx.send(DebugEvent::Evaluate(r));
            }
```

- [ ] **Step 5: Update the `DebugSession` methods**

```rust
    pub fn stack_trace(&self, thread_id: i64) -> Vec<FrameInfo> {
        let _ = self.cmd_tx.send(DebugCommand::StackTrace { thread_id });
        match self.event_rx.recv() {
            Ok(DebugEvent::StackTrace(frames)) => frames,
            _ => Vec::new(),
        }
    }

    pub fn scopes(&self, frame_id: i64) -> Vec<Scope> {
        let _ = self.cmd_tx.send(DebugCommand::Scopes { frame_id });
        match self.event_rx.recv() {
            Ok(DebugEvent::Scopes(s)) => s,
            _ => Vec::new(),
        }
    }

    pub fn evaluate(&self, frame_id: i64, expr: &str) -> Result<EvalOutcome, String> {
        let _ = self.cmd_tx.send(DebugCommand::Evaluate { frame_id, expr: expr.to_string() });
        match self.event_rx.recv() {
            Ok(DebugEvent::Evaluate(r)) => r,
            _ => Err("debug session ended".to_string()),
        }
    }
```

- [ ] **Step 6: Update the existing core tests' inspection calls**

Any pre-Phase-10 test that calls `session.stack_trace()` now needs `stack_trace(1)`; `session.scopes(0)` stays valid (frameId 0 = the first frame of the first `stack_trace` call this stop) **only if** the test called `stack_trace` first this stop. Update the existing tests that call `scopes(0)`/`evaluate(0, …)` without a preceding `stack_trace` to call `session.stack_trace(1)` first and use the returned `frames[0].id`. Specifically update `scopes_still_read_current_fiber_locals` (Task 2) and any Phase 5/6 scopes/evaluate test to:

```rust
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let scopes = session.scopes(top);
```

(Grep `\.scopes(` / `\.evaluate(` / `\.stack_trace(` in the debug.rs tests and fix each call to thread a `stack_trace(1)` first. This is mechanical; the frame ids are 0-based per stop so most will still be `0`, but routing through `stack_trace` is what populates `frame_table`.)

- [ ] **Step 7: Update the DAP driver/server arms for the new signatures**

In `crates/wren-dap/src/session.rs`, the `StackTrace`/`Scopes`/`Evaluate` driver arms must pass the ids. StackTrace reads `threadId`; each emitted frame uses `f.id`:

```rust
                DriverCommand::StackTrace { request } => {
                    let thread_id = request["arguments"]["threadId"].as_i64().unwrap_or(1);
                    let frames = session.as_ref().map(|s| s.stack_trace(thread_id)).unwrap_or_default();
                    let stack_frames: Vec<Value> = frames.iter().map(|f| {
                        let source = match registry.path_for(&f.module) {
                            Some(path) => json!({ "name": format!("{}.wren", f.module), "path": path }),
                            None => json!({ "name": f.module }),
                        };
                        json!({ "id": f.id, "name": f.name, "line": f.line, "column": 0, "source": source })
                    }).collect();
                    let total = stack_frames.len();
                    write(&writer, &response_with_seq(&seq, &request, json!({
                        "stackFrames": stack_frames, "totalFrames": total,
                    })));
                }
```

In `crates/wren-dap/src/server.rs`, the `scopes`/`evaluate` arms already read `frameId`; ensure they pass it as `i64` (the core now takes `i64`):

```rust
            "scopes" => { let _ = driver.send(DriverCommand::Scopes { request: message.clone() }); }
            "evaluate" => { let _ = driver.send(DriverCommand::Evaluate { request: message.clone() }); }
```

and in the corresponding `session.rs` driver arms, read `frameId` as `i64` (no `as i32`):

```rust
                DriverCommand::Scopes { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0);
                    let scopes = session.as_ref().map(|s| s.scopes(frame_id)).unwrap_or_default();
                    // …existing JSON building unchanged…
                }
                DriverCommand::Evaluate { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0);
                    let expr = request["arguments"]["expression"].as_str().unwrap_or("").to_string();
                    let resp = match session.as_ref().map(|s| s.evaluate(frame_id, &expr)) {
                        // …existing match arms unchanged…
                    };
                    // …
                }
```

(Keep the surrounding JSON-building exactly as it is; only the id type/threadId read changes.)

- [ ] **Step 8: Run the tests + suites**

Run: `cargo test -p wren-core --features debug --lib caller_fiber_stack_and_locals_are_inspectable` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (existing tests updated to thread `stack_trace(1)`)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 9: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-dap/src
git commit -m "feat(debug): per-fiber stackTrace/scopes/evaluate via frame table"
```

---

## Task 4: DAP e2e + docs

**Files:**
- Create: `crates/wren-dap/tests/fixtures/fiber_threads.wren`
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`

**Interfaces:**
- Consumes: the DAP `threads`/`stackTrace(threadId)`/`scopes(frameId)`/`variables` wiring (Tasks 1, 3).

- [ ] **Step 1: Create the fixture**

Create `crates/wren-dap/tests/fixtures/fiber_threads.wren`:

```wren
var worker = Fiber.new {
  var x = 42
  System.print(x)
}
worker.call()
System.print("done")
```

- [ ] **Step 2: Write the failing e2e test**

Add to `crates/wren-dap/tests/dap_e2e.rs` (raw-frame harness style; breakpoint on line 3 inside the worker, then enumerate threads and inspect the caller's stack):

```rust
#[test]
fn fibers_appear_as_threads_with_caller_stack() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let prog = fixture("fiber_threads.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":3}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut thread_count = 0;
    let mut caller_has_frames = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"threads"}))).unwrap();
        }
        if m["command"] == "threads" && m["type"] == "response" {
            thread_count = m["body"]["threads"].as_array().map(|a| a.len()).unwrap_or(0);
            // Request the caller fiber's stack (thread id 2).
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"stackTrace","arguments":{"threadId":2}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            caller_has_frames = m["body"]["stackFrames"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
            client.write_all(&frame(serde_json::json!({"seq":12,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" { break; }
    }
    assert_eq!(thread_count, 2, "worker + caller main");
    assert!(caller_has_frames, "caller fiber should have a non-empty stack");

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 3: Run to verify it fails (then passes)**

Run: `cargo test -p wren-dap --test dap_e2e fibers_appear_as_threads_with_caller_stack`
Expected: With Tasks 1+3 already merged, this should PASS. If you are implementing Task 4 in isolation against an earlier state it would FAIL on `thread_count == 2`. Confirm it PASSES on the current branch.

- [ ] **Step 4: Run the suites**

Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo test --workspace` (feature off) → 0 failures
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 5: Docs**

Update `crates/wren-dap/README.md` and `editors/vscode/README.md`: the debugger now presents **Wren fibers as threads** — when stopped inside a fiber started via `Fiber.call`/`Fiber.try`, the Threads/Call-Stack view lists the current fiber and its suspended callers, and you can inspect each fiber's stack frames, scopes, variables, and evaluate expressions in them. Note the limitations: only the current fiber and its caller chain are listed (arbitrary suspended fibers held in variables are not enumerable); resume/step are global (they advance the whole VM, not a single fiber).

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap/tests crates/wren-dap/README.md editors/vscode/README.md
git commit -m "test(dap): fibers-as-threads e2e + docs"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — fiber-walk shim* → Task 1 (`shimDebugFiberCaller`).
- *Component 1 — per-stop fiber + frame registries* → `threads` + `reset_stop_state` (Task 1); `frame_table`/`next_frame_id` + `thread_fiber`/`alloc_frame_id` (Task 3).
- *Component 2 — RefTarget carries the fiber* → Task 2.
- *Component 3 — fiber-parameterized commands* → `Threads`/`threads()` (Task 1); `StackTrace{thread_id}`/`Scopes{frame_id}`/`Evaluate{frame_id}` + `FrameInfo.id` (Task 3).
- *Component 4 — DAP wiring* → `threads` routing (Task 1); `stackTrace`/`scopes`/`evaluate` id passing (Task 3); e2e + docs (Task 4).
- *stopped threadId = 1 / global resume* → unchanged (Task 3 stackTrace reads threadId but the stopped event + continue/next/pause keep threadId 1, never altered).
- *No C patch / feature-off byte-identical* → only `shimDebugFiberCaller` (always-compiled shim); every task runs the feature-off build.
- *Testing (core unit, e2e, regression)* → Tasks 1–4.

**Placeholder scan:** No TBD/TODO. Task 3 Step 6/7 reference "existing JSON building unchanged" / "existing match arms unchanged" — these are *preservation* instructions (keep the current code), not missing content; the changed lines (id types, threadId read, frame `id` emission) are shown in full. Task 2's test passes pre-refactor by design (a behavior-preservation guard), which is stated.

**Type consistency:** `ThreadInfo { id: i64, name: String }`; `FrameInfo { name, line, module, id: i64 }`; `RefTarget::Locals/Module { fiber: u64, frame: i32 }`; `Target::Locals/Module(u64, i32)`; `build_scopes(hook, fiber: u64, frame: i32)`; `build_variables(vm, hook, var_ref)` (fiber param dropped); `DebugCommand::{Threads, StackTrace{thread_id:i64}, Scopes{frame_id:i64}, Evaluate{frame_id:i64,expr}}`; `DebugSession::{threads(), stack_trace(i64), scopes(i64), evaluate(i64,&str)}`; `thread_fiber(&DebugHook, i64)->Option<u64>`; `alloc_frame_id(&mut DebugHook, u64, i32)->i64`; `reset_stop_state(&mut DebugHook, *mut ObjFiber)`; `shimDebugFiberCaller(*mut ObjFiber)->*mut ObjFiber` are consistent across tasks. The current fiber is enumerated first (reset_stop_state pushes `fiber` before walking callers), so thread id 1 = current, preserving the `stopped` event's `threadId: 1`.

**Ordering:** Task 1 adds enumeration + `threads()` (the thread list appears; stackTrace still current-fiber). Task 2 refactors refs to carry the fiber (behavior-preserving). Task 3 adds the frame table and switches stackTrace/scopes/evaluate to resolve thread/frame ids (the cross-fiber inspection works), updating existing tests + DAP arms to the new signatures. Task 4 adds the e2e + docs. Each task ends green and independently reviewable.
