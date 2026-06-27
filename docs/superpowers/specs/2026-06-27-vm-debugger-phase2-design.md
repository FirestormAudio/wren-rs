# Phase 2 — Stepping + local-variable inspection

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phase 1 (`docs/superpowers/specs/2026-06-27-vm-debugger-design.md`, merged as `67ce282`)

## Goal

Make a stopped debug session genuinely useful: step through source line by line
(over / into / out) and inspect in-scope local variables with rendered values at
any stop. Driven from Rust via the existing `DebugSession` API; no DAP layer yet.

## Scope

In scope:
- **Stepping** — over / into / out, line-granular. Breakpoints still fire mid-step.
- **Locals** — at a stop, list the local variables in scope at the current
  execution point, per frame, each with a rendered value string.

Out of scope (deferred to later phases):
- Exception-on-error (pause at a failing line before unwinding).
- Conditional breakpoints / watch / expression evaluation.
- The `wren-dap` Debug Adapter Protocol server.

## Constraints (inherited from Phase 1)

- All debug code behind the `debug` cargo feature; default builds compile none of
  it. Unlike Task 1a's source lines (which benefit everyone via stack traces),
  `debug_locals` helps only the debugger, so its *population* is gated on the
  feature AND on a debugger actually being attached (`debug::is_attached()`): the
  `ObjFunction.debug_locals` field always exists but stays empty without the
  feature (so `serialize`/struct code needs no `cfg`), and the compiler only fills
  it under `#[cfg(feature = "debug")]` when attached. This makes the invariant
  clean — `debug_locals` exist ⟺ compiled for an active session ⟺ unoptimized
  (Component 0) ⟺ ip-ranges align with the serialized bytecode — so misaligned
  entries are never produced. Default builds pay ~zero cost (an empty vec, no
  remap work).
- One process-global trampoline, never uninstalled at the C level; all behavior
  thread-local. New per-VM state (the registry) is also thread-local.
- All C-state reads happen on the VM thread inside the parked hook. Value
  rendering must NOT re-enter the interpreter (no Wren method dispatch, no
  allocation that could trigger GC during a pause).
- C shims read live `ObjFiber`/`CallFrame`/`ObjFn` fields, mirroring the existing
  `shimDebug*` functions. No new Rust dependencies (std only).

## Architecture

Both capabilities extend the existing `wren-core` debug core (`src/vm/debug.rs`)
and the parked-hook command channel from Phase 1. No new crate.

```
DebugSession (controller thread)
  step_over/step_in/step_out, locals(frame)   ──cmd──►  parked hook (VM thread)
                                              ◄─event─   stop line / Vec<LocalVar>
                                                            │ reads via shims:
                                                            │  frame fn ptr + ip
DebugInfo pipeline (load time, VM thread):                  │  slot value render
  compiler emits DebugLocal (instr-index space)             ▼
   → serialize remaps to byte offsets (offset_map)     DEBUG_INFO registry
   → build_c_function_static registers ObjFn* → info   (thread-local, by ObjFn*)
```

## Component 0 — Unoptimized compilation under a debugger

`debug_locals` records live ranges as **instruction indices** captured during
codegen. But the optimizer (`optimize::optimize` for top-level code;
`optimize::optimize_function_body` — constant folding, peephole, DCE, escape
analysis, scalar replacement — for nested functions) runs after codegen and
shifts/removes instructions, which would invalidate those indices. `source_spans`
survive because the optimizer rewrites them in lockstep; arbitrary index *ranges*
cannot piggyback on that.

Resolution (standard `-O0`-while-debugging behavior): **when a debugger is
attached on the current thread, skip optimization.** A feature-gated predicate
`debug::optimizations_disabled() -> bool` returns true iff the `debug` feature is
on AND a hook is installed on this thread (`HOOK` thread-local is `Some`). Both
optimizer entry points early-return when it is true. Because `attach_debugger`
runs before `interpret` → `compile` on the same thread, debug sessions compile
the raw codegen stream, so `debug_locals` (and `source_spans`) align 1:1 with the
bytecode that `serialize` consumes.

This means **a debug session executes unoptimized bytecode** — expected and
desirable (no fused/eliminated instructions to confuse stepping). Crucially, code
compiled *without* an attached debugger — including the entire existing test
suite, even under `--features debug` — still optimizes identically, so no
bytecode test regresses. The non-feature build's predicate is a `const false`, so
the optimizer is untouched there.

## Component 1 — Stepping

`DebugHook` gains:

```rust
enum StepKind { Over, Into, Out }
struct StepMode { kind: StepKind, start_depth: i32 }
// field: step: Option<StepMode>
```

Three new commands resume execution after recording the current call depth
(`shimDebugFrameCount`): `StepOver`, `StepIn`, `StepOut`. On each line change the
trampoline stops if **either** a breakpoint matches **or** the active step
condition is met:

- **Over:** line changed AND `numFrames <= start_depth`
- **Into:** line changed (any depth)
- **Out:** `numFrames < start_depth` (then the next line change at that depth)

When a stop fires for any reason, `step` is cleared. Breakpoints take precedence
(they fire even when a step is active). Stepping is line-granular: the existing
`last_line` dedup already gives "next distinct source line."

`DebugSession` gains `step_over()`, `step_in()`, `step_out()`. Each sends its
command; the next stop arrives through the existing `wait_stopped() -> Option<i32>`
flow (returns the new line, or `None` if the program terminated).

## Component 2 — DebugInfo generation

The C VM discards local names. The Rust compiler has them. So we emit a side
table per function, in three stages:

**Compiler (`emit.rs`), under `#[cfg(feature = "debug")]`:**
- `add_local` records the local's `start_ip` = current bytecode length
  (instruction-index space) and slot = its index in `self.locals`.
- `end_scope`, when popping each local, records `end_ip` = current bytecode
  length and appends `DebugLocal { name, slot, start_ip, end_ip }` to a
  per-function list.
- Function-level locals / parameters that are never popped by `end_scope` are
  flushed at function finalization with `end_ip` = final bytecode length.
- The list is carried out of the compiler alongside the existing
  `(instructions, constants, source_spans)` output.

**`ObjFunction`:** carries `debug_locals: Vec<DebugLocal>` (instruction-index
space), next to `source_spans`.

**`serialize()`:** remaps each `DebugLocal`'s `start_ip`/`end_ip` from
instruction indices to serialized **byte** offsets using the existing
`offset_map` (the same mechanism Task 1a used for source lines), producing
`SerializedFunction.debug_locals: Vec<DebugLocal>` in byte-offset space. Nested
functions recurse, each carrying their own list.

**Registry:** a feature-gated thread-local
`DEBUG_INFO: RefCell<HashMap<usize, FunctionDebugInfo>>` keyed by the C `ObjFn*`
pointer (as `usize`). `build_c_function_static` inserts each function's
`debug_locals` at load time (same site that fills source lines), for the main
function and all nested functions. Readable by the hook on the same VM thread.

`FunctionDebugInfo` holds `Vec<DebugLocal { name: String, slot: u8, start: u32,
end: u32 }>` (byte offsets).

Registry lifetime: function objects reachable from modules/classes persist for
the VM's life, so pointer keys stay valid. Pointer reuse after GC of an
unreachable function is a known edge case, accepted for this phase (a stale entry
would simply be looked up by a new function that has its own entry overwriting
it at load).

## Component 3 — Locals inspection

New command `Locals { frame_index: i32 }`, serviced inside the parked hook on the
VM thread. `frame_index` uses the **same ordering as `stack_trace()`** — `0` =
innermost/current frame. The hook converts this to the raw C frame index
(`raw = numFrames - 1 - frame_index`) before calling the shims. Steps:

1. Get the frame's `ObjFn*` and current ip via two new shims:
   `shimDebugFrameFn(fiber, index) -> *const c_void` and
   `shimDebugFrameIp(fiber, index) -> c_int` (`frame->ip - fn->code.data`).
2. Look up `FunctionDebugInfo` in `DEBUG_INFO` by the fn pointer. Missing → empty.
3. Filter locals whose `[start, end)` byte range contains the current ip.
4. For each surviving local, read and render its value with
   `shimDebugRenderSlot(vm, fiber, frame_index, slot) -> const char*`, which reads
   `frame->stackStart[slot]` and classifies it:
   - `IS_NUM` → formatted number
   - `IS_BOOL` → `true` / `false`
   - `IS_NULL` → `null`
   - `IS_STRING` → the string contents (quoted)
   - otherwise → `[ClassName]` via `wrenGetClass(vm, v)->name`

   The result is written to a thread-local static buffer and returned as
   `const char*`; Rust copies it immediately into an owned `String`. No Wren code
   runs; `wrenGetClass` is a non-dispatching lookup.

Returns `Vec<LocalVar { name: String, value: String }>` via
`DebugSession::locals(frame_index: i32) -> Vec<LocalVar>` (request/response within
the pause, like `stack_trace()`).

## API additions (`DebugSession`)

```rust
pub fn step_over(&self);                 // resume; next stop via wait_stopped()
pub fn step_in(&self);
pub fn step_out(&self);
pub fn locals(&self, frame_index: i32) -> Vec<LocalVar>;
// pub struct LocalVar { pub name: String, pub value: String }
```

## File structure

- `crates/wren-core/src/compiler/types.rs` — `DebugLocal` type; `emit.rs` —
  instrument `add_local` / `end_scope` + function-finalization flush.
- `crates/wren-core/src/objects/function.rs` — `ObjFunction.debug_locals`.
- `crates/wren-core/src/vm/serialize.rs` — remap into
  `SerializedFunction.debug_locals`.
- `crates/wren-core/src/vm/mod.rs` — `DEBUG_INFO` registry population in
  `build_c_function_static`.
- `crates/wren-core/csrc/shim.{c,h}` — `shimDebugFrameFn`, `shimDebugFrameIp`,
  `shimDebugRenderSlot`.
- `crates/wren-core/src/vm/ffi.rs` — gated externs for the new shims.
- `crates/wren-core/src/vm/debug.rs` — `StepKind`/`StepMode`/`LocalVar`, new
  commands/events, `step_*()` + `locals()`, `DEBUG_INFO` registry + lookup. If
  this file grows unwieldy, split stepping and locals into submodules under
  `src/vm/debug/`.
- `crates/wren-core/tests/debug_phase2.rs` — integration tests via public API.

## Testing strategy

- **Stepping (unit, feature-gated):** a script spanning multiple lines and a
  function call; for each of over/into/out, set an initial breakpoint, then assert
  the exact stop-line sequence the step kind produces (e.g. step-over does not
  descend into a called function; step-in does; step-out returns to the caller
  line).
- **Locals (unit):** stop inside a nested block; assert the in-scope set by name
  and rendered value, AND that a local from an already-closed sibling block is
  **absent** (this is the test that proves live-range filtering, not just
  "list all locals"). Cover a primitive and an object (`[ClassName]`).
- **DebugInfo remap (unit, in serialize.rs):** assert `debug_locals` byte ranges
  align with the produced bytecode for a small hand-built function (mirrors the
  Task 1a `source_lines` test).
- **Integration (`tests/debug_phase2.rs`, `#![cfg(feature = "debug")]`):** drive
  step + locals through the public `DebugSession` API end to end.
- **Regression:** full `cargo test --workspace` (feature off) stays green. Also
  run the suite **with** `--features debug`: emitting `debug_locals` is debug-info
  collection only and must not alter emitted bytecode, so the existing bytecode
  tests must pass identically with the feature on.

## Open risks

- **Slot ↔ stack alignment:** the compiler reserves slot 0 (receiver), and local
  slot indices already account for it, so `frame->stackStart[slot]` should map
  directly. The locals test with a known value verifies this empirically.
- **Caller-frame ip:** for non-top frames `frame->ip` is the return address, so
  locals filtering for a caller frame uses the post-call ip. Acceptable; the
  primary inspection target is the stopped (top) frame.
- **Compiler cost:** emitting `debug_locals` adds compile-time work and memory,
  but it is gated behind the `debug` feature (§Constraints), so default builds
  produce an empty list and pay ~nothing. The new shims (`shimDebugFrameFn`,
  `shimDebugFrameIp`, `shimDebugRenderSlot`) take a **raw** C frame index; the
  conversion from `stack_trace()` ordering happens once in the hook.
