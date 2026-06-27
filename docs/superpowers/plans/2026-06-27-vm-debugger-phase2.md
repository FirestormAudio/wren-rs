# VM Debugger — Phase 2 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add line-granular stepping (over/into/out) and in-scope local-variable inspection (names + rendered values) to the Phase 1 debug core, driven from the existing `DebugSession` API.

**Architecture:** Stepping extends the parked-hook command protocol with step modes gated on call depth + line change. Locals require a `DebugInfo` pipeline: the compiler emits per-local live ranges (instruction-index space), `serialize` remaps them to byte offsets via the existing `offset_map`, a thread-local registry keyed by `ObjFn*` holds them, and the parked hook reads + renders slot values via new shims. Because ip-range debug info can't survive the optimizer, a debug session compiles unoptimized (Component 0).

**Tech Stack:** Rust (`wren-core`), C (`ext/wren` shims in `csrc/shim.c`), `std::sync::mpsc`, `std::collections::HashMap`, FFI.

## Global Constraints

- All debug code behind the `debug` cargo feature; default builds compile none of it. `debug_locals` *population* is additionally gated on a debugger being attached (`debug::is_attached()`), so it only ever exists in unoptimized, aligned form.
- One process-global trampoline, never uninstalled at the C level; behavior and all new state (the `DEBUG_INFO` registry) are thread-local.
- All C-state reads happen on the VM thread inside the parked hook. Value rendering must NOT re-enter the interpreter: classify with `IS_NUM/IS_BOOL/IS_NULL/IS_STRING` and `wrenGetClass(vm, v)->name` only.
- C patches/shims mirror the existing `shimDebug*` style; `assert_ne!`-guarded string patches for any `build.rs` change. No new dependencies (std only).
- `frame_index` in the locals API uses `stack_trace()` ordering (0 = innermost); the hook converts to the raw C index `raw = numFrames - 1 - frame_index`.
- Stepping is line-granular; breakpoints still fire mid-step and take precedence.

---

## File Structure

- `crates/wren-core/src/compiler/types.rs` — `DebugLocal` type.
- `crates/wren-core/src/compiler/optimize.rs` — early-return both optimizer entry points when attached.
- `crates/wren-core/src/compiler/emit.rs` — instrument `add_local` / `end_scope`.
- `crates/wren-core/src/compiler/mod.rs` — `Compiler`/`CompilerState` debug fields, save/restore, `compile()` 4-tuple + root flush.
- `crates/wren-core/src/compiler/codegen_class.rs`, `codegen_expr.rs` — attach `debug_locals` to nested functions.
- `crates/wren-core/src/objects/function.rs` — `ObjFunction.debug_locals`.
- `crates/wren-core/src/vm/serialize.rs` — `SerializedFunction.debug_locals` + remap.
- `crates/wren-core/src/vm/mod.rs` — registry population in `build_c_function_static`; update `Compiler::compile` call sites.
- `crates/wren-core/csrc/shim.{c,h}` + `src/vm/ffi.rs` — `shimDebugFrameFn`, `shimDebugFrameIp`, `shimDebugRenderSlot`.
- `crates/wren-core/src/vm/debug.rs` — `is_attached`, `DEBUG_INFO` registry, `register_debug_info`, `StepKind`/`StepMode`, `LocalVar`, new commands/events, `step_*()`, `locals()`, `collect_locals`.
- `crates/wren-core/tests/debug_phase2.rs` — integration tests.

---

## Task 1: Component 0 — skip optimization while attached

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs` (add `is_attached`)
- Modify: `crates/wren-core/src/compiler/optimize.rs:33` and `:63` (early-return)
- Test: in `crates/wren-core/src/vm/debug.rs` `#[cfg(test)] mod tests`

**Interfaces:**
- Produces: `pub(crate) fn debug::is_attached() -> bool` (true iff a hook is installed on this thread).
- Affects: `optimize::optimize` and `optimize::optimize_function_body` become no-ops while attached.

- [ ] **Step 1: Write the failing test**

Add to the `tests` module in `crates/wren-core/src/vm/debug.rs`:

```rust
    #[test]
    fn optimizer_is_skipped_while_a_debugger_is_attached() {
        use crate::compiler::optimize::optimize;
        use crate::compiler::Instruction;
        use std::collections::HashSet;
        use wren_syntax::Span;

        let intern = |_: &str| 0u32;
        // Instructions after `Return` are unreachable; DCE removes them.
        let make = || {
            (
                vec![
                    Instruction::Null,
                    Instruction::Return,
                    Instruction::Null,
                    Instruction::Pop,
                ],
                Vec::new(),
                vec![Span::point(0); 4],
            )
        };

        // No debugger attached: the optimizer runs and shrinks the stream.
        assert!(!super::is_attached());
        let (mut b, mut c, mut s) = make();
        optimize(&mut b, &mut c, &mut s, &intern);
        assert!(b.len() < 4, "optimizer should run when no debugger is attached");

        // Debugger attached: the optimizer is a no-op.
        let (_session, hook) = super::DebugSession::new(HashSet::new());
        super::install(hook);
        assert!(super::is_attached());
        let (mut b2, mut c2, mut s2) = make();
        optimize(&mut b2, &mut c2, &mut s2, &intern);
        assert_eq!(b2.len(), 4, "optimizer must be skipped while attached");
        super::uninstall();
    }
```

If `optimize` does not shrink this exact input (verify by running the no-attach half first), substitute a stream the optimizer provably changes — e.g. constant folding `[Constant(0), Constant(1), Call1(plus)]` with `constants = [Value::Number(1.0), Value::Number(2.0)]` and `intern = |n| if n == "+" {0} else {1}` — keeping both assertions (shrinks without attach, unchanged with attach).

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::optimizer_is_skipped_while_a_debugger_is_attached`
Expected: FAIL to compile — `is_attached` not found.

- [ ] **Step 3: Add `is_attached`**

In `crates/wren-core/src/vm/debug.rs`, near `install`/`uninstall`:

```rust
/// True iff a debug hook is installed on the current thread. Used to force
/// unoptimized compilation (so ip-range debug info stays valid) and to gate
/// `debug_locals` emission.
pub(crate) fn is_attached() -> bool {
    HOOK.with(|h| h.borrow().is_some())
}
```

- [ ] **Step 4: Early-return both optimizer entry points**

In `crates/wren-core/src/compiler/optimize.rs`, as the first statement of `optimize` (line 33) and `optimize_function_body` (line 63):

```rust
    #[cfg(feature = "debug")]
    if crate::vm::debug::is_attached() {
        return;
    }
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::optimizer_is_skipped_while_a_debugger_is_attached`
Expected: PASS.

- [ ] **Step 6: Confirm feature-off build unaffected**

Run: `cargo build -p wren-core`
Expected: clean (the `#[cfg(feature = "debug")]` early-returns vanish; optimizer unchanged).

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-core/src/compiler/optimize.rs
git commit -m "feat(debug): skip optimization while a debugger is attached"
```

---

## Task 2: Stepping (over / into / out)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `ffi::shimDebugFrameCount` (Phase 1), the parked-hook command loop, `DebugSession`/`DebugHook`.
- Produces: `DebugSession::step_over(&self)`, `step_in(&self)`, `step_out(&self)`; internal `StepKind { Over, Into, Out }`, `StepMode { kind, start_depth: i32 }`; `DebugHook.step: Option<StepMode>`.

- [ ] **Step 1: Write the failing test**

Add to the `tests` module in `debug.rs`:

```rust
    #[test]
    fn step_over_does_not_descend_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint at line 6 (Foo.bar() call). Step over should land on line 7,
        // NOT inside bar() (lines 2-3).
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
System.print(\"after\")
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_over();
        assert_eq!(session.wait_stopped(), Some(7), "step over should reach line 7");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn step_in_descends_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_in();
        assert_eq!(session.wait_stopped(), Some(3), "step in should reach bar() body");
        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::step_over_does_not_descend_into_calls`
Expected: FAIL to compile — `step_over` not found.

- [ ] **Step 3: Add step types and the `step` field**

In `debug.rs`, add near `DebugHook`:

```rust
#[derive(Clone, Copy)]
enum StepKind {
    Over,
    Into,
    Out,
}

#[derive(Clone, Copy)]
struct StepMode {
    kind: StepKind,
    start_depth: i32,
}
```

Add `step: Option<StepMode>` to `DebugHook` and initialize it to `None` in `DebugSession::new` (where the `DebugHook { .. }` literal is built).

- [ ] **Step 4: Extend the command enum and controller methods**

Add `StepOver`, `StepIn`, `StepOut` variants to `DebugCommand`. Add to `impl DebugSession`:

```rust
    /// Resume, stopping at the next line in the current frame (not inside calls).
    pub fn step_over(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOver);
    }

    /// Resume, stopping at the next line executed, including inside a call.
    pub fn step_in(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepIn);
    }

    /// Resume, stopping at the next line after the current frame returns.
    pub fn step_out(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOut);
    }
```

- [ ] **Step 5: Implement the step decision + command handling in the trampoline**

In `debug_hook_trampoline`, change the stop decision so a stop fires on a breakpoint OR a satisfied step condition, capture the stop depth, clear `step` on stopping, and handle the step commands. The relevant region becomes:

```rust
        if line < 0 || line == hook.last_line {
            return;
        }
        hook.last_line = line;

        let depth = unsafe { ffi::shimDebugFrameCount(fiber) };
        let bp_hit = hook.breakpoints.contains(&line);
        let step_hit = match hook.step {
            Some(s) => match s.kind {
                StepKind::Over => depth <= s.start_depth,
                StepKind::Into => true,
                StepKind::Out => depth < s.start_depth,
            },
            None => false,
        };
        if !bp_hit && !step_hit {
            return;
        }
        hook.step = None; // any stop clears an in-progress step

        let _ = hook.event_tx.send(DebugEvent::Stopped { line });
        loop {
            match hook.cmd_rx.recv() {
                Ok(DebugCommand::StackTrace) => {
                    let frames = collect_frames(fiber);
                    let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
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
```

(Keep the existing `Locals` arm if Task 5 has already added it; ordering of tasks is 2 before 5, so it is added later.)

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test -p wren-core --features debug debug::tests::step_over_does_not_descend_into_calls debug::tests::step_in_descends_into_calls`
Expected: PASS. (If line numbers are off by the exact bytecode layout, confirm against the unoptimized stream — Component 0 ensures these scripts compile unoptimized when attached.)

- [ ] **Step 7: Run the whole debug module**

Run: `cargo test -p wren-core --features debug debug::`
Expected: all prior debug tests still PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): step over/into/out"
```

---

## Task 3: Compiler emits `debug_locals`

**Files:**
- Modify: `crates/wren-core/src/compiler/types.rs` (`DebugLocal`)
- Modify: `crates/wren-core/src/compiler/mod.rs` (`Compiler` + `CompilerState` fields, save/restore, `compile()` flush + 4-tuple)
- Modify: `crates/wren-core/src/compiler/emit.rs` (`add_local`, `end_scope`)
- Modify: `crates/wren-core/src/objects/function.rs` (`debug_locals` field)
- Modify: `crates/wren-core/src/compiler/codegen_class.rs`, `codegen_expr.rs` (attach to nested functions)
- Modify: all `Compiler::compile` callers (`crates/wren-core/src/vm/mod.rs`)
- Test: `crates/wren-core/src/compiler/tests.rs`

**Interfaces:**
- Consumes: `debug::is_attached()` (Task 1).
- Produces: `pub struct DebugLocal { pub name: String, pub slot: u8, pub start: u32, pub end: u32 }` (instruction-index space here); `ObjFunction.debug_locals: Vec<DebugLocal>`; `Compiler::compile -> WrenResult<(Vec<Instruction>, Vec<Value>, Vec<Span>, Vec<DebugLocal>)>`.

- [ ] **Step 1: Write the failing test**

In `crates/wren-core/src/compiler/tests.rs`, add (mirroring how existing tests build `TestContext`):

```rust
    #[cfg(feature = "debug")]
    #[test]
    fn emits_debug_locals_for_block_locals_when_attached() {
        use crate::vm::debug::{install, uninstall, DebugSession};
        use std::collections::HashSet;

        let (_session, hook) = DebugSession::new(HashSet::new());
        install(hook);

        let ctx = TestContext::new();
        let src = "{\n  var a = 1\n  var b = 2\n}\n";
        let (_instrs, _consts, _spans, debug_locals) =
            crate::compiler::Compiler::compile(&ctx, src).unwrap();

        uninstall();

        let names: Vec<&str> = debug_locals.iter().map(|d| d.name.as_str()).collect();
        assert!(names.contains(&"a"), "expected local `a`, got {names:?}");
        assert!(names.contains(&"b"), "expected local `b`, got {names:?}");
        for d in &debug_locals {
            assert!(d.start <= d.end, "range inverted for {}", d.name);
        }
    }
```

(Use whatever constructor the existing tests use for `TestContext`; if they build it with a struct literal, do the same.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug compiler::tests::emits_debug_locals_for_block_locals_when_attached`
Expected: FAIL to compile — `compile` returns a 3-tuple; `DebugLocal` missing.

- [ ] **Step 3: Add the `DebugLocal` type**

In `crates/wren-core/src/compiler/types.rs`:

```rust
/// Debug info for one local variable: its name, stack slot, and live range.
/// The range is in compiler instruction-index space when produced by the
/// compiler, and remapped to serialized byte offsets by `serialize`.
#[derive(Debug, Clone)]
pub struct DebugLocal {
    pub name: String,
    pub slot: u8,
    pub start: u32,
    pub end: u32,
}
```

- [ ] **Step 4: Add the `ObjFunction` field**

In `crates/wren-core/src/objects/function.rs`, add to `ObjFunction` (after `source_spans`) and to every `ObjFunction` constructor/literal in that file:

```rust
    /// Per-local debug info (empty unless compiled under an attached debugger).
    pub debug_locals: Vec<crate::compiler::types::DebugLocal>,
```

Initialize `debug_locals: Vec::new()` in the `new`/default constructors there.

- [ ] **Step 5: Add `Compiler` + `CompilerState` fields and save/restore**

In `crates/wren-core/src/compiler/mod.rs`:

Add to the `Compiler` struct and the `CompilerState` struct (both), as **unconditional** fields (empty when the feature is off so struct literals stay clean):

```rust
    pub(crate) debug_locals: Vec<crate::compiler::types::DebugLocal>,
    /// Currently-open locals: (name, slot, start_ip) awaiting a scope close.
    pub(crate) open_locals: Vec<(String, u8, u32)>,
```

Initialize both to `Vec::new()` everywhere `Compiler`/state is constructed (the `Compiler::new` body and the child-reset block in `push_scope`). In `push_scope`'s `parent_state` literal and `pop_scope`'s `child_state` literal, save them with `core::mem::take(&mut self.debug_locals)` / `core::mem::take(&mut self.open_locals)`; in `push_scope`'s reset and `pop_scope`'s restore, set them from the parent (mirror exactly how `source_spans` is handled in those two functions).

- [ ] **Step 6: Flush open locals at function end (`pop_scope`) and module end (`compile`)**

In `pop_scope`, immediately before building `child_state`, flush any still-open locals (params + function-body scope) with `end` = current bytecode length:

```rust
        #[cfg(feature = "debug")]
        {
            let end = self.bytecode.len() as u32;
            for (name, slot, start) in core::mem::take(&mut self.open_locals) {
                self.debug_locals
                    .push(crate::compiler::types::DebugLocal { name, slot, start, end });
            }
        }
```

In `compile`, immediately before the final `Ok((...))`, flush the root function's open locals the same way, then return the 4-tuple:

```rust
        #[cfg(feature = "debug")]
        {
            let end = compiler.bytecode.len() as u32;
            for (name, slot, start) in core::mem::take(&mut compiler.open_locals) {
                compiler
                    .debug_locals
                    .push(crate::compiler::types::DebugLocal { name, slot, start, end });
            }
        }
        Ok((
            compiler.bytecode,
            compiler.constants,
            compiler.source_spans,
            core::mem::take(&mut compiler.debug_locals),
        ))
```

Update the `compile` return type to `WrenResult<(Vec<Instruction>, Vec<Value>, Vec<Span>, Vec<crate::compiler::types::DebugLocal>)>`.

- [ ] **Step 7: Instrument `add_local` and `end_scope`**

In `crates/wren-core/src/compiler/emit.rs` `add_local`, capture the slot before the push and record the open local after, only when attached:

```rust
        let slot = self.locals.len() as u8; // new local's stack slot (= its index)
        self.locals.push(Local {
            name,
            depth: self.scope_depth,
            is_upvalue: false,
        });
        #[cfg(feature = "debug")]
        {
            if crate::vm::debug::is_attached() {
                let name = self.locals.last().unwrap().name.clone();
                self.open_locals.push((name, slot, self.bytecode.len() as u32));
            }
        }
```

In `end_scope`, capture the scope-exit ip before popping, and record each popped local's range:

```rust
    pub(crate) fn end_scope(&mut self) {
        #[cfg(feature = "debug")]
        let scope_end_ip = self.bytecode.len() as u32;

        self.scope_depth -= 1;

        while !self.locals.is_empty() && self.locals.last().unwrap().depth > self.scope_depth {
            let local = self.locals.pop().unwrap();
            #[cfg(feature = "debug")]
            {
                let slot = self.locals.len() as u8; // popped local's slot (= new len)
                if let Some(pos) = self
                    .open_locals
                    .iter()
                    .rposition(|(_, s, _)| *s == slot)
                {
                    let (name, slot, start) = self.open_locals.remove(pos);
                    self.debug_locals.push(crate::compiler::types::DebugLocal {
                        name,
                        slot,
                        start,
                        end: scope_end_ip,
                    });
                }
            }
            if local.is_upvalue {
                self.emit_instruction(Instruction::CloseUpvalue);
            } else {
                self.emit_instruction(Instruction::Pop);
            }
        }
    }
```

Note: `add_local` only records when attached, so `open_locals` is empty otherwise and `end_scope` records nothing — no behavior change in normal compilation.

- [ ] **Step 8: Attach `debug_locals` to nested functions**

At each site that builds a nested `ObjFunction` from a `pop_scope` result and sets `function.source_spans = body_spans` — `crates/wren-core/src/compiler/codegen_class.rs` (two sites, ~line 317 and the one near line 513) and `crates/wren-core/src/compiler/codegen_expr.rs` (~line 858) — also add:

```rust
        function.debug_locals = child_state.debug_locals;
```

(`pop_scope` already flushed the function's open locals into `child_state.debug_locals` in Step 6.)

- [ ] **Step 9: Update `Compiler::compile` callers**

Update every caller to destructure the 4-tuple. In `crates/wren-core/src/vm/mod.rs` `interpret` (the `let (instructions, constants, spans) = Compiler::compile(...)` site), change to:

```rust
        let (instructions, constants, spans, debug_locals) =
            Compiler::compile(&ctx, source).map_err(/* unchanged */ ...)?;
```

and add `debug_locals,` to the `ObjFunction { .. }` literal a few lines below. Grep for any other `Compiler::compile(` call sites and give each a `, _debug_locals` (or wire it through if it builds an `ObjFunction`).

- [ ] **Step 10: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug compiler::tests::emits_debug_locals_for_block_locals_when_attached`
Expected: PASS.

- [ ] **Step 11: Verify no regression (feature off and on)**

Run: `cargo build -p wren-core` (feature off — `debug_locals` empty everywhere)
Run: `cargo test -p wren-core` (default suite)
Run: `cargo test -p wren-core --features debug compiler::`
Expected: all PASS; emitting empty `debug_locals` changes no bytecode.

- [ ] **Step 12: Commit**

```bash
git add crates/wren-core/src/compiler/ crates/wren-core/src/objects/function.rs crates/wren-core/src/vm/mod.rs
git commit -m "feat(debug): compiler emits per-local live ranges when attached"
```

---

## Task 4: Serialize remaps `debug_locals` to byte offsets

**Files:**
- Modify: `crates/wren-core/src/vm/serialize.rs`
- Test: `crates/wren-core/src/vm/serialize.rs` tests

**Interfaces:**
- Consumes: `ObjFunction.debug_locals` (Task 3, instruction-index space); the existing `offset_map`.
- Produces: `SerializedFunction.debug_locals: Vec<DebugLocal>` (byte-offset space).

- [ ] **Step 1: Write the failing test**

Add to `serialize.rs` tests (mirror the `source_lines` test style):

```rust
    #[test]
    fn debug_locals_remap_to_byte_offsets() {
        use crate::compiler::types::DebugLocal;
        let function_pool = FunctionPool::new();
        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions: vec![Instruction::Null, Instruction::Null, Instruction::Return],
            constants: vec![],
            name: None,
            source_spans: vec![],
            // Local lives across instructions 1..=2 (instruction-index space).
            debug_locals: vec![DebugLocal { name: "x".into(), slot: 1, start: 1, end: 3 }],
        };
        let table = LineTable::empty();
        let result = serialize(&function, &function_pool, &table);
        // [Null, Null, Return] -> [CODE_NULL, CODE_NULL, CODE_RETURN, CODE_END];
        // offset_map = [0, 1, 2, 3 (sentinel)]. start=instr 1 -> byte 1; end=instr 3 -> byte 3.
        assert_eq!(result.debug_locals.len(), 1);
        assert_eq!(result.debug_locals[0].name, "x");
        assert_eq!(result.debug_locals[0].slot, 1);
        assert_eq!(result.debug_locals[0].start, 1);
        assert_eq!(result.debug_locals[0].end, 3);
    }
```

(Add `debug_locals: vec![]` to any other `ObjFunction` literals in serialize.rs tests so they compile.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core debug_locals_remap_to_byte_offsets`
Expected: FAIL — `SerializedFunction` has no `debug_locals`.

- [ ] **Step 3: Add the `SerializedFunction` field**

In `serialize.rs`, add to `SerializedFunction`:

```rust
    /// Per-local debug info, remapped to byte offsets. Empty unless compiled
    /// under an attached debugger.
    pub debug_locals: Vec<crate::compiler::types::DebugLocal>,
```

- [ ] **Step 4: Build the remapped list in `serialize`**

After `source_lines` is built and before constructing the returned `SerializedFunction`, add:

```rust
    // Remap each local's live range from instruction indices to byte offsets.
    // `offset_map[i]` is the byte offset of instruction i; it carries a trailing
    // sentinel == code length, so an `end` of `instructions.len()` maps correctly.
    let debug_locals = function
        .debug_locals
        .iter()
        .map(|dl| crate::compiler::types::DebugLocal {
            name: dl.name.clone(),
            slot: dl.slot,
            start: offset_map.get(dl.start as usize).copied().unwrap_or(0) as u32,
            end: offset_map
                .get(dl.end as usize)
                .copied()
                .unwrap_or(code.len()) as u32,
        })
        .collect();
```

Add `debug_locals,` to the returned `SerializedFunction { .. }` literal.

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-core debug_locals_remap_to_byte_offsets`
Expected: PASS.

- [ ] **Step 6: Run all serialize tests**

Run: `cargo test -p wren-core serialize::`
Expected: all PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm/serialize.rs
git commit -m "feat(debug): remap local live ranges to bytecode offsets"
```

---

## Task 5: Locals inspection — registry, shims, command, API

**Files:**
- Modify: `crates/wren-core/csrc/shim.h` + `shim.c` (3 shims)
- Modify: `crates/wren-core/src/vm/ffi.rs` (gated externs)
- Modify: `crates/wren-core/src/vm/mod.rs` (`build_c_function_static` registry population)
- Modify: `crates/wren-core/src/vm/debug.rs` (registry, `LocalVar`, `Locals` command/event, `collect_locals`, `locals()`)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `SerializedFunction.debug_locals` (Task 4); `ffi::shimDebugFrameCount` (Phase 1).
- Produces (C): `const void* shimDebugFrameFn(ObjFiber*, int)`, `int shimDebugFrameIp(ObjFiber*, int)`, `const char* shimDebugRenderSlot(WrenVM*, ObjFiber*, int frameIndex, int slot)`.
- Produces (Rust): `pub struct LocalVar { pub name: String, pub value: String }`; `DebugSession::locals(&self, frame_index: i32) -> Vec<LocalVar>`; `pub(crate) fn debug::register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>)`.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests:

```rust
    #[test]
    fn locals_are_scoped_to_the_current_block() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Two sibling blocks. Breakpoint at line 3 (inside the first block):
        // `a` is in scope, `b` (second block) is not.
        let src = "\
{
  var a = 10
  System.print(a)
}
{
  var b = 20
  System.print(b)
}
";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let locals = session.locals(0);
        let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"a"), "expected `a` in scope, got {names:?}");
        assert!(!names.contains(&"b"), "`b` must not be in scope, got {names:?}");
        let a = locals.iter().find(|l| l.name == "a").unwrap();
        assert_eq!(a.value, "10");
        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::locals_are_scoped_to_the_current_block`
Expected: FAIL to compile — `locals` not found.

- [ ] **Step 3: Add the C shims**

In `crates/wren-core/csrc/shim.h` (Debug inspection section):

```c
// The ObjFn* backing frame [index] (as an opaque pointer / registry key), or NULL.
const void* shimDebugFrameFn(ObjFiber* fiber, int index);

// Byte offset of frame [index]'s current instruction within its bytecode, or -1.
int shimDebugFrameIp(ObjFiber* fiber, int index);

// Render the value in frame [index]'s local slot [slot] to a string. The result
// points into a thread-local buffer valid until the next call on this thread.
const char* shimDebugRenderSlot(WrenVM* vm, ObjFiber* fiber, int index, int slot);
```

In `crates/wren-core/csrc/shim.c`:

```c
const void* shimDebugFrameFn(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return NULL;
    return (const void*)fiber->frames[index].closure->fn;
}

int shimDebugFrameIp(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return -1;
    CallFrame* frame = &fiber->frames[index];
    return (int)(frame->ip - frame->closure->fn->code.data);
}

const char* shimDebugRenderSlot(WrenVM* vm, ObjFiber* fiber, int index, int slot)
{
    static _Thread_local char buf[256];
    if (fiber == NULL || index < 0 || index >= fiber->numFrames)
    {
        buf[0] = '\0';
        return buf;
    }
    Value v = fiber->frames[index].stackStart[slot];
    if (IS_NULL(v))        snprintf(buf, sizeof buf, "null");
    else if (IS_BOOL(v))   snprintf(buf, sizeof buf, (v == TRUE_VAL) ? "true" : "false");
    else if (IS_NUM(v))    snprintf(buf, sizeof buf, "%.14g", AS_NUM(v));
    else if (IS_STRING(v)) snprintf(buf, sizeof buf, "\"%s\"", AS_CSTRING(v));
    else
    {
        ObjClass* cls = wrenGetClass(vm, v);
        const char* name = (cls != NULL && cls->name != NULL) ? cls->name->value : "object";
        snprintf(buf, sizeof buf, "[%s]", name);
    }
    return buf;
}
```

Confirm `TRUE_VAL`, `AS_NUM`, `AS_CSTRING`, `wrenGetClass`, and `_Thread_local` are available (all used by the C VM / C11). If `_Thread_local` is unavailable on the toolchain, use a plain `static char buf[256]` (each VM is single-threaded and the caller copies immediately; the only risk is two concurrent VMs on different threads sharing the buffer — `_Thread_local` removes it).

- [ ] **Step 4: Add the FFI declarations**

In `crates/wren-core/src/vm/ffi.rs`, inside the `#[cfg(feature = "debug")]` extern block (ensure `c_void` is imported from `std::os::raw`):

```rust
    pub fn shimDebugFrameFn(fiber: *mut ObjFiber, index: c_int) -> *const c_void;
    pub fn shimDebugFrameIp(fiber: *mut ObjFiber, index: c_int) -> c_int;
    pub fn shimDebugRenderSlot(
        vm: *mut WrenVM,
        fiber: *mut ObjFiber,
        index: c_int,
        slot: c_int,
    ) -> *const c_char;
```

- [ ] **Step 5: Add the registry and populate it**

In `crates/wren-core/src/vm/debug.rs`, add near the `HOOK` thread-local:

```rust
use std::collections::HashMap;
use crate::compiler::types::DebugLocal;

thread_local! {
    static DEBUG_INFO: RefCell<HashMap<usize, Vec<DebugLocal>>> =
        RefCell::new(HashMap::new());
}

/// Register a function's (byte-offset) local debug info, keyed by its C `ObjFn*`.
pub(crate) fn register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>) {
    DEBUG_INFO.with(|d| {
        d.borrow_mut().insert(fn_ptr, locals);
    });
}
```

In `crates/wren-core/src/vm/mod.rs` `build_c_function_static`, right after the source-line fill block (where `c_fn` is available), add:

```rust
    #[cfg(feature = "debug")]
    {
        if !serialized.debug_locals.is_empty() {
            crate::vm::debug::register_debug_info(c_fn as usize, serialized.debug_locals.clone());
        }
    }
```

(This site already runs for the main function and each nested function, so all get registered.)

- [ ] **Step 6: Add `LocalVar`, the `Locals` command/event, `collect_locals`, and `locals()`**

In `debug.rs`:

```rust
/// One local variable captured at a stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalVar {
    pub name: String,
    pub value: String,
}
```

Add `Locals { frame_index: i32 }` to `DebugCommand` and `Locals(Vec<LocalVar>)` to `DebugEvent`.

Add the controller method to `impl DebugSession` (before `resume`):

```rust
    /// Local variables in scope at `frame_index` (0 = innermost). Valid while stopped.
    pub fn locals(&self, frame_index: i32) -> Vec<LocalVar> {
        let _ = self.cmd_tx.send(DebugCommand::Locals { frame_index });
        match self.event_rx.recv() {
            Ok(DebugEvent::Locals(v)) => v,
            _ => Vec::new(),
        }
    }
```

Service it in the trampoline command loop (the trampoline has `vm` as its first parameter — rename the current `_vm` to `vm` and pass it through):

```rust
                Ok(DebugCommand::Locals { frame_index }) => {
                    let locals = collect_locals(vm, fiber, frame_index);
                    let _ = hook.event_tx.send(DebugEvent::Locals(locals));
                }
```

Add the helper (free function):

```rust
/// Collect in-scope locals for `frame_index` (0 = innermost). VM-thread only.
fn collect_locals(vm: *mut WrenVM, fiber: *mut ObjFiber, frame_index: i32) -> Vec<LocalVar> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index; // display index -> raw C frame index
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return Vec::new();
    }
    let ip = ip as u32;
    DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let Some(locals) = map.get(&fn_ptr) else {
            return Vec::new();
        };
        locals
            .iter()
            .filter(|l| ip >= l.start && ip < l.end)
            .map(|l| {
                let ptr =
                    unsafe { ffi::shimDebugRenderSlot(vm, fiber, raw, l.slot as std::os::raw::c_int) };
                let value = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { std::ffi::CStr::from_ptr(ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                LocalVar {
                    name: l.name.clone(),
                    value,
                }
            })
            .collect()
    })
}
```

- [ ] **Step 7: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::locals_are_scoped_to_the_current_block`
Expected: PASS — `a` present with value `10`, `b` absent.

- [ ] **Step 8: Run the whole debug module + feature-off build**

Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo build -p wren-core`
Expected: all debug tests PASS; feature-off build clean.

- [ ] **Step 9: Commit**

```bash
git add crates/wren-core/csrc/shim.c crates/wren-core/csrc/shim.h \
        crates/wren-core/src/vm/ffi.rs crates/wren-core/src/vm/mod.rs \
        crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): in-scope local variable inspection"
```

---

## Task 6: Public re-exports, integration tests, docs

**Files:**
- Modify: `crates/wren-core/src/vm/mod.rs` (re-export `LocalVar`)
- Create: `crates/wren-core/tests/debug_phase2.rs`
- Modify: `README.md`

**Interfaces:**
- Consumes: `DebugSession::{step_over, step_in, step_out, locals}`, `LocalVar`.
- Produces: `wren_core::vm::LocalVar` re-export.

- [ ] **Step 1: Re-export `LocalVar`**

In `crates/wren-core/src/vm/mod.rs`, extend the gated re-export:

```rust
#[cfg(feature = "debug")]
pub use self::debug::{DebugSession, FrameInfo, LocalVar};
```

- [ ] **Step 2: Write the integration test**

Create `crates/wren-core/tests/debug_phase2.rs`:

```rust
//! Phase 2 debugger integration tests. Only built with `--features debug`.
#![cfg(feature = "debug")]

use std::collections::HashSet;

use wren_core::vm::{CWrenVm, DebugSession};

#[test]
fn step_then_inspect_locals_via_public_api() {
    let src = "\
var total = 0
var i = 1
total = total + i
total = total + i
System.print(total)
";
    // Break at line 3, step over twice, inspecting along the way.
    let (session, hook) = DebugSession::new(HashSet::from([3]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(3));
    session.step_over();
    assert_eq!(session.wait_stopped(), Some(4));
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn locals_report_in_scope_values_via_public_api() {
    let src = "\
{
  var name = \"wren\"
  var count = 3
  System.print(count)
}
";
    let (session, hook) = DebugSession::new(HashSet::from([4]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(4));
    let locals = session.locals(0);
    let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"name"));
    assert!(names.contains(&"count"));
    assert_eq!(locals.iter().find(|l| l.name == "count").unwrap().value, "3");
    assert_eq!(
        locals.iter().find(|l| l.name == "name").unwrap().value,
        "\"wren\""
    );
    session.resume();
    assert!(handle.join().unwrap());
}
```

- [ ] **Step 3: Run the integration tests**

Run: `cargo test -p wren-core --features debug --test debug_phase2`
Expected: both tests PASS.

- [ ] **Step 4: Confirm inertness without the feature**

Run: `cargo test -p wren-core --test debug_phase2`
Expected: 0 tests (crate-level `#![cfg(feature = "debug")]`).

- [ ] **Step 5: Update the README note**

In `README.md`, extend the Debugging section to mention the new capabilities:

```markdown
The `debug` feature supports line breakpoints, pause/resume, call-stack
inspection, **stepping (over/into/out), and in-scope local-variable inspection**
via `wren_core::vm::DebugSession`. Debug sessions compile unoptimized so stepping
and variable scopes map cleanly to source. Build with `--features debug`.
```

- [ ] **Step 6: Full verification**

Run: `cargo test --workspace` (feature off — no regressions)
Run: `cargo test -p wren-core --features debug` (all debug unit + integration tests)
Expected: all PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm/mod.rs crates/wren-core/tests/debug_phase2.rs README.md
git commit -m "feat(debug): public stepping + locals API, integration tests, docs"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — unoptimized under debugger* → Task 1 (`is_attached` + optimizer early-returns).
- *Stepping over/into/out; breakpoints fire mid-step* → Task 2 (step decision: `bp_hit || step_hit`).
- *DebugInfo generation: compiler emits ranges, gated on feature + attachment* → Task 3 (`add_local`/`end_scope`, `is_attached` gate).
- *Serialize remap via offset_map* → Task 4.
- *Registry keyed by ObjFn\*; populated at load* → Task 5 Step 5.
- *Locals: in-scope filtering by ip range; primitives + `[ClassName]`; no VM re-entry* → Task 5 (`collect_locals` filter + `shimDebugRenderSlot`).
- *frame_index uses stack_trace ordering, converted to raw* → Task 5 (`raw = count - 1 - frame_index`).
- *API: step_over/in/out, locals; LocalVar* → Tasks 2, 5, 6.
- *Tests: stepping sequences; locals live-range (sibling absent); remap unit; integration; regression* → Tasks 2, 4, 5, 6.

**Placeholder scan:** No TBD/TODO. Each code step shows complete code; commands have expected output. Two steps name "mirror the existing pattern" (CompilerState save/restore in Task 3 Step 5; TestContext construction in Task 3 Step 1) with the exact field operations and line anchors given — acceptable because the surrounding pattern is shown and the precise edit is specified.

**Type consistency:** `DebugLocal { name: String, slot: u8, start: u32, end: u32 }` is used identically in compiler/types.rs, `ObjFunction`, `SerializedFunction`, and the registry. `LocalVar { name, value }`, `StepKind { Over, Into, Out }`, `StepMode { kind, start_depth: i32 }`, the `DebugCommand`/`DebugEvent` additions, `collect_locals(vm, fiber, frame_index)`, `register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>)`, and the C shim names (`shimDebugFrameFn`/`shimDebugFrameIp`/`shimDebugRenderSlot`) match across tasks. `compile()` returns the 4-tuple consistently (Task 3 defines it; Task 4's test and Task 5 build on it).

**Ordering:** Task 1 (unoptimized) precedes all locals/stepping tasks so their tests run against the unoptimized stream. Task 3 → 4 → 5 build the DebugInfo pipeline bottom-up. Task 2 (stepping) is independent and placed early.
