# Phase 10 — fibers as threads

**Date:** 2026-06-29
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–9 (debugger + `wren-dap` + VS Code + inspection + evaluate +
conditional bp/logpoints/pause + exception-on-error + multi-file/module
breakpoints, latest merge `779c546`).

## Goal

Present each live Wren fiber — the currently-executing fiber plus its suspended
caller chain — as a DAP "thread," with full per-fiber inspection: each thread's
call stack, and scopes / variables / evaluate on any frame of any listed fiber.
The second slice of roadmap group **D**.

## Roadmap context

Group **D** = the remaining large debugger capabilities, sliced into three
phases: Phase 9 (multi-file/module breakpoints ✅), **Phase 10 — fibers as
threads** (this), then Phase 11 — attach. Phase 9's per-frame source attribution
carries over to every fiber's frames here.

## Background: Wren fibers

Wren fibers are **cooperative coroutines** — only one runs at a time
(`vm->fiber`); the rest are suspended. When fiber A runs fiber B via
`B.call()`/`B.try()`, B becomes current and `B->caller == A` (A suspended). Wren
keeps **no global registry** of all live fibers (they are ordinary heap objects),
so the only fibers reliably enumerable from a stopped VM are the current fiber and
its `->caller` chain. Arbitrary suspended fibers held in a variable but not in the
call chain are **not** enumerable — and are out of scope.

## Why this is needed

Today the DAP `threads` request is hardcoded to `[{id:1, name:"main"}]`; the
`stopped` event, `stackTrace`, `scopes`, and `evaluate` all use `threadId: 1` and
ignore it. The hook always inspects the current fiber (`vm->fiber`). So when a
program stops inside a called fiber, the editor cannot see or inspect the
suspended caller fibers' stacks.

## Scope

In scope:
- Enumerate the current fiber + its `->caller` chain as DAP threads at each stop.
- `threads` returns that list; the `stopped` event reports the current fiber's
  thread id.
- `stackTrace(threadId)` returns the selected fiber's frames.
- `scopes(frameId)` / `variables(varRef)` / `evaluate(frameId, expr)` operate on
  the frame of whichever fiber that frameId belongs to.

Out of scope (deferred):
- Arbitrary suspended fibers not in the caller chain (not enumerable).
- Per-thread resume / stepping a specific fiber: `continue`/`next`/`stepIn`/
  `stepOut`/`pause` stay **global** (they resume the whole VM; cooperative fibers
  have a single execution point). `threadId` on those requests is accepted and
  ignored.
- Thread `started`/`exited` lifecycle events (VS Code re-requests `threads` at
  each stop; the list is rebuilt per stop).
- Naming fibers by user-assigned names (Wren fibers have none).

## Constraints

- **No C VM patch.** Only read-only shims (`shimDebugFiberCaller`) + Rust/DAP
  changes; feature-off builds stay byte-identical (the shim is an unused C
  function when `debug` is off; all callers are debug-gated Rust).
- All debug runtime code stays behind the `debug` feature.
- The hook runs in the parked-hook model on the VM thread; fiber pointers are read
  only while parked, never dereferenced in Rust, and reset each stop.
- **Backward-compatible thread/frame ids:** the current fiber is always thread id
  1 (matching the old hardcoded value); single-fiber programs see exactly one
  thread. Client-supplied thread ids and frame ids are resolved through per-stop
  tables — never cast to raw pointers — so a bad id yields an empty result, not a
  crash.
- No new dependencies.

## Component 0 — fiber-walk shim

New shim in `crates/wren-core/csrc/shim.c` (+ `shim.h` prototype, + `ffi.rs`
decl):

```c
// The caller fiber of `fiber` (the fiber suspended waiting on it), or NULL.
// Read-only; valid only while the VM is parked.
ObjFiber* shimDebugFiberCaller(ObjFiber* fiber);
```

It returns `fiber->caller` (the same field `shimDebugFiberErrorIsCaught` walks),
guarding `fiber == NULL`. The returned pointer crosses the FFI as `*mut ObjFiber`
and is used only as an opaque handle to pass back into the existing fiber-taking
shims.

## Component 1 — per-stop fiber + frame registries

The `DebugHook` gains two per-stop tables (reset at the start of every stop,
alongside the existing `ref_table`/`next_ref`):

```rust
threads: Vec<u64>,                      // enumerated fiber pointers; thread id = index + 1
frame_table: HashMap<i64, (u64, i32)>,  // DAP frameId -> (fiber_ptr, frame_index)
next_frame_id: i64,                     // per-stop frameId allocator
```

When the hook stops (both the line hook and the error hook), before sending
`Stopped`, it enumerates fibers: start at the current `fiber`, follow
`shimDebugFiberCaller` until NULL, pushing each pointer into `threads` (current
fiber first → id 1). `frame_table` is cleared and `next_frame_id` reset to 0.

Helpers:
- `thread_fiber(hook, thread_id: i64) -> Option<u64>` → `threads.get(thread_id-1)`.
- `alloc_frame_id(hook, fiber: u64, frame: i32) -> i64` → insert into `frame_table`,
  return the id.
- `frame_target(hook, frame_id: i64) -> Option<(u64, i32)>` → `frame_table.get`.

## Component 2 — `RefTarget` carries the fiber

`RefTarget::Locals`/`Module` currently carry only a frame index and are resolved
against the current fiber. They must carry the fiber so a var_ref allocated for a
caller fiber's frame resolves correctly later:

```rust
enum RefTarget {
    Locals { fiber: u64, frame: i32 },
    Module { fiber: u64, frame: i32 },
    Object { value: u64 },   // unchanged — Values are global handles
}
```

- `build_scopes(hook, fiber: u64, frame: i32)` allocates `Locals`/`Module` refs
  carrying `fiber`.
- `build_variables` resolves `Locals`/`Module` using the **stored** `fiber`
  (cast to `*mut ObjFiber`), not the current one. `Object` is unchanged.

The stored fiber pointers originate only from the per-stop `threads` set, are
valid while parked, and are dropped when `ref_table` resets each stop.

## Component 3 — fiber-parameterized commands

New + changed `DebugCommand` / `DebugEvent` and `DebugSession` methods:

- `DebugCommand::Threads` → `DebugEvent::Threads(Vec<ThreadInfo>)` where
  `pub struct ThreadInfo { pub id: i64, pub name: String }`. `DebugSession::threads()`.
  The hook returns one `ThreadInfo { id: i+1, name: format!("fiber {}", i+1) }`
  per enumerated fiber.
- `DebugCommand::StackTrace { thread_id: i64 }` → resolves the fiber via
  `thread_fiber`; `collect_frames(fiber)`; each `FrameInfo` is assigned an `id`
  via `alloc_frame_id(hook, fiber, frame_index)`. `FrameInfo` gains
  `pub id: i64`. `DebugSession::stack_trace(thread_id: i64)`.
- `DebugCommand::Scopes { frame_id: i64 }` → `frame_target` → `build_scopes(hook,
  fiber, frame_index)`. `DebugSession::scopes(frame_id: i64)`.
- `DebugCommand::Evaluate { frame_id: i64, expr }` → `frame_target` → evaluate
  against `(fiber, frame_index)`. `DebugSession::evaluate(frame_id, expr)`.
- `DebugCommand::Variables { var_ref }` unchanged (its `RefTarget` now carries the
  fiber).

`collect_frames`, `build_scopes`, `build_variables`, and the evaluator already
take/use a fiber pointer through the shims; only the **selected** fiber changes.
A `thread_id`/`frame_id` that resolves to nothing returns an empty vec / an error,
never a panic.

## Component 4 — DAP wiring

- `threads`: return `session.threads()` as `[{ id, name }, …]` (was hardcoded).
- `stopped` event: `threadId` = the current fiber's id (always 1, since the
  current fiber is enumerated first); keep `allThreadsStopped: true` (all fibers
  are suspended at a stop).
- `stackTrace`: read `arguments.threadId`, call `stack_trace(thread_id)`, emit each
  frame with its `source` (Phase 9) and its `id` (the allocated frameId).
- `scopes`/`evaluate`: read `arguments.frameId` and pass it through (now a
  `frame_table` key, not a bare frame index).
- `continue`/`next`/`stepIn`/`stepOut`/`pause`: unchanged (global; `threadId`
  ignored).

## Error handling

- `shimDebugFiberCaller(NULL)` → NULL (chain terminates).
- An out-of-range `thread_id` → `thread_fiber` returns `None` → empty frames.
- An unknown `frame_id` → `frame_target` returns `None` → empty scopes / an
  `Err("unknown frame")` from evaluate.
- A var_ref whose stored fiber is stale cannot occur within a stop (refs reset
  each stop); across stops the ref_table is cleared, so old ids miss → empty.

## Testing strategy

- **Core unit (feature-gated):**
  - a program where `main` creates `worker = Fiber.new { … }` and calls
    `worker.call()`, with a breakpoint inside the worker: at the stop,
    `threads()` returns 2 — `id 1` (the worker, current) and `id 2` (main, the
    caller); `stack_trace(2)` returns main's frames; `scopes`/`variables` on a
    main frame read main's locals (distinct from the worker's);
  - a single-fiber program: `threads()` returns exactly one thread (`id 1`), and
    `stack_trace(1)` matches the pre-Phase-10 frames.
- **wren-dap e2e:** a fiber program → `threads` returns 2; `stackTrace` of the
  caller thread (`threadId: 2`) shows its frames; `variables` of a caller frame
  reads its locals.
- **Regression:** full `cargo test --workspace` (feature off, byte-identical) +
  feature-on green; all Phase 1–9 single-fiber unit + e2e tests pass unchanged
  (1 thread, `threadId` 1, frameIds read back from `stackTrace`).

## Open risks

- **Frame-id namespace vs. existing tests:** existing e2e read the frameId back
  from the `stackTrace` response (rather than hardcoding it), so allocating
  frameIds from a per-stop counter is compatible. The plan verifies no test
  hardcodes a frameId.
- **Caller chain depth / cycles:** the `->caller` chain is acyclic and bounded
  (a fiber cannot transitively be its own caller), so enumeration terminates; the
  plan still caps iteration defensively.
- **Fiber pointer validity:** enumerated fiber pointers are read and used only
  while parked (the VM thread is stopped inside the hook), and dropped when the
  per-stop tables reset — never held across resume or dereferenced in Rust.
- **`stopped` threadId stability:** the current fiber is always id 1, so the
  `stopped` event and global resume requests keep using `threadId: 1`,
  preserving Phase 1–9 behavior.
