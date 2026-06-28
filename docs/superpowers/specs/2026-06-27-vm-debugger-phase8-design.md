# Phase 8 — exception-on-error (break on runtime errors)

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–7 (debugger + `wren-dap` + VS Code + inspection + evaluate +
conditional breakpoints/logpoints/pause, latest merge `bc961dc`).

## Goal

Stop the debugger at the point a **runtime error** occurs — before the fiber
unwinds — so the user can inspect the failing frame (stack, locals, fields,
evaluate) at the moment of failure. Two DAP exception-breakpoint filters select
**which** errors break: **all runtime errors** and **uncaught errors only**.
This completes roadmap group **C** (the runtime-error-path feature deferred from
Phase 7).

## Roadmap context

Group **C** = execution control. Phase 7 delivered conditional breakpoints,
logpoints, and pause (the hook-stop-decision features). Phase 8 is the remaining
piece: the runtime-error path, which needs a second C patch point and
caught/uncaught classification. Deferred to later groups: function/data
breakpoints, `hitCondition`, multi-file/module breakpoints, fibers-as-threads,
attach (group D).

## Scope

In scope:
- Break at a runtime error **before the fiber unwinds**, with the error frame and
  call chain still intact, reusing all Phase 1–6 inspection.
- Two DAP `setExceptionBreakpoints` filters: **`all`** (every runtime error, even
  ones a `Fiber.try` would catch) and **`uncaught`** (only errors that will
  terminate the program — no `FIBER_TRY` in the caller chain). `uncaught` is the
  default-on filter.
- A DAP `exceptionInfo` request returning the rendered error value/description.
- `stopped` events carry `reason: "exception"`.

Out of scope (deferred):
- Catching/altering the error or "fix and continue" — resume only lets the error
  propagate normally.
- `hitCondition` on exceptions, exception filter *conditions*, function/data
  breakpoints.
- Multi-fiber inspection (the stop inspects the current fiber's frames, as today).

## Constraints

- All debug runtime + C-patch code behind the `debug` cargo feature; feature-off
  builds stay **byte-identical** (the new C patch is gated on
  `CARGO_FEATURE_DEBUG`, exactly like the existing `DEBUG_HOOK` patch).
- The error hook runs in the **parked-hook model**: the VM thread parks *inside*
  the hook while stopped, services inspection commands over the existing channel,
  and **never re-enters the interpreter** (no VM re-entry, no Wren execution).
- A C `Value` (the error, locals, etc.) crosses the FFI only as an opaque `u64`
  handle, valid while parked, **never dereferenced in Rust** (Phase 5 contract).
- No new dependencies.

## Component 0 — C patch: the error hook

`runtimeError(vm)` has exactly one caller — the `RUNTIME_ERROR()` macro
(`wren_vm.c`), which runs `STORE_FRAME()` immediately before it. We splice a
null-checked error-hook call **between** them. Mirrors the existing
`patch_wren_vm_debug` style (global function pointer + setter + a macro that
no-ops when no hook is installed):

```c
// [patched by build.rs] Error hook fires at a runtime error, before unwind.
typedef void (*WrenDebugErrorHookFn)(WrenVM* vm, ObjFiber* fiber);
static WrenDebugErrorHookFn wrenDebugErrorHook = NULL;
void shimSetDebugErrorHook(WrenDebugErrorHookFn fn) { wrenDebugErrorHook = fn; }

#define DEBUG_ERROR_HOOK() \
    do { if (wrenDebugErrorHook != NULL) { wrenDebugErrorHook(vm, fiber); } } while (false)
```

and the `RUNTIME_ERROR()` macro becomes:

```c
#define RUNTIME_ERROR()                          \
    do {                                         \
      STORE_FRAME();                             \
      DEBUG_ERROR_HOOK();   /* <-- new, gated */ \
      runtimeError(vm);                          \
      if (vm->fiber == NULL) return WREN_RESULT_RUNTIME_ERROR; \
      fiber = vm->fiber;                         \
      LOAD_FRAME();                              \
      DISPATCH();                                \
    } while (false)
```

At the hook firing: frames are stored (`ip` synced), `vm->fiber->error` is set,
and the caller chain is fully intact (`runtimeError` has not unwound). On hook
return (user resumed), `runtimeError` runs exactly as today.

The patch is applied only inside `patch_wren_vm_debug` (already gated on
`CARGO_FEATURE_DEBUG`). The new call site is the single `STORE_FRAME();`-followed
-by-`runtimeError(vm);` sequence inside the macro definition.

## Component 1 — classification + error-value shims

Two new read-only shims (no mutation, return while parked):

- `shimDebugFiberErrorIsCaught(ObjFiber* fiber) -> bool` — walks `fiber->caller`
  from the current fiber; returns true if any fiber in the chain has
  `state == FIBER_TRY` (the same condition `runtimeError` uses to transfer
  control). This is "the error is/would be caught"; its negation is "uncaught".
- `shimDebugFiberError(ObjFiber* fiber) -> uint64_t` — returns the fiber's
  `error` Value as a `u64` handle (for rendering via the existing
  `shimDebugRenderValue`).

## Component 2 — Rust error-hook + filter state

A cloneable `ExceptionFilters(Arc<Mutex<Filters>>)` handle (mirrors `Pause`):
```rust
struct Filters { all: bool, uncaught: bool }
// ExceptionFilters: new(), set(all, uncaught), snapshot() -> (bool, bool)
```
The `DebugHook` holds a clone (set via `new_with_handles`, extended to take the
filters alongside `breakpoints`/`pause`), plus a per-stop slot for the current
error handle.

A new hook entrypoint — the Rust function installed via `shimSetDebugErrorHook`,
dispatched through the same trampoline pattern as the line hook — fires on a
runtime error:
1. Read `(all, uncaught) = filters.snapshot()`. If neither is set → return
   immediately (no stop; error propagates).
2. If `uncaught` and not `all`, classify via `shimDebugFiberErrorIsCaught`; if the
   error is caught, return without stopping.
   - `all` → always stop. `uncaught` only → stop iff `!is_caught`. Both → stop on
     every error (the broader filter wins).
3. To stop: stash the error handle (`shimDebugFiberError`) for `exceptionInfo`,
   reset the per-stop `ref_table` (handles valid only this stop), send
   `DebugEvent::Stopped { line, reason: "exception" }` (line from the stored
   frame), and **park** in the existing command loop until resumed — servicing
   `stackTrace`/`scopes`/`variables`/`evaluate` exactly as a line stop does.

No new stop *channel* is needed: the error hook reuses `DebugEvent::Stopped` and
the event pump (`wait_event`) from Phase 7; `reason: "exception"` flows through
the driver unchanged.

## Component 3 — DAP wiring (`wren-dap`)

- `initialize` capabilities: add `supportsExceptionInfoRequest: true` and
  `exceptionBreakpointFilters: [ {filter:"all", label:"All Runtime Errors",
  default:false}, {filter:"uncaught", label:"Uncaught Errors", default:true} ]`.
- `setExceptionBreakpoints`: read the `filters` array, set
  `ExceptionFilters::set(all = filters.contains("all"), uncaught =
  filters.contains("uncaught"))`. Reply success (DAP `breakpoints` body optional;
  reply an empty/`null` body as the other arms do). Handled on the reader thread
  (like `setBreakpoints`/`pause`) sharing the same `Arc` with the hook.
- `exceptionInfo`: forward to the driver/session; respond with
  `{ exceptionId: "RuntimeError", description: <rendered error>, breakMode:
  "always", details: { message: <rendered error> } }`. The rendered error comes
  from the stashed handle via `shimDebugRenderValue`.
- `stopped` with `reason: "exception"` is emitted by the existing pump when the
  error hook sends `Stopped`.
- The `ExceptionFilters` handle is created once in `run()` and threaded through
  `spawn_driver`/`launch` into `new_with_handles`, exactly as `Pause` was in
  Phase 7.

## Resume semantics

At an exception stop the only forward action is **continue/resume**: the hook
returns, `runtimeError` unwinds (or transfers to a `FIBER_TRY` caller), and the
program proceeds — terminating with the normal stack trace (→ `terminated` +
`exited`) if uncaught, or resuming the catching fiber if caught. Stepping is not
offered at an exception stop (there is no "next instruction" to step to before
the unwind). If the user steps anyway, treat it as resume.

## Error handling

- Filters both off → the hook returns immediately; zero overhead beyond the null
  check + one snapshot read; behavior identical to no debugger.
- `shimDebugFiberError` on a fiber with no error → should not occur (the hook only
  fires from `RUNTIME_ERROR`, which requires `wrenHasError`); the shim guards a
  null/None error by returning a null handle, rendered as `"<no error>"`.
- The classification walk is bounded by the caller chain length and reads only
  `state`/`caller`; no allocation, no mutation, safe while parked.
- `exceptionInfo` requested when not stopped at an exception (no stashed handle) →
  respond with a benign empty description rather than erroring.

## Testing strategy

- **Core unit (feature-gated, at a runtime error):**
  - an uncaught error (e.g. calling a missing method, or `1/0`-style abort) with
    the `uncaught` filter → stops with `reason == "exception"`; the error is
    inspectable (`stack_trace` non-empty, the stashed error renders to the
    expected message); resume → program terminates (`is_ok()` is false).
  - a `Fiber.try { ... }`-caught error with **only** `uncaught` → does NOT stop
    (program completes); with `all` → DOES stop.
  - filters both off → never stops even on an uncaught error.
  - `wait_stopped`/`wait_event` still serve the exception stop like any other.
- **wren-dap e2e:** `setExceptionBreakpoints(["uncaught"])` then run a program
  that errors → a `stopped(exception)` event; an `exceptionInfo` request returns
  the rendered description; continue → `terminated`.
- **Regression:** full `cargo test --workspace` (feature off, **byte-identical**
  C build) + feature-on green; the new C patch must not alter feature-off output.

## Open risks

- **Macro splice fragility:** the `RUNTIME_ERROR()` patch matches the exact
  `STORE_FRAME();\n        runtimeError(vm);` text. Like the existing patches it
  asserts the anchor is found at build time (fail loud if upstream changes).
- **Re-fire / multiple errors:** `RUNTIME_ERROR()` can be reached again after a
  caught error resumes execution; each distinct runtime error fires the hook
  once. This is correct (each is a real error); there is no per-line dedup for
  exceptions (unlike line breakpoints).
- **Error set without `RUNTIME_ERROR`:** a few sites set `vm->fiber->error`
  directly and rely on a subsequent `wrenHasError(fiber) → RUNTIME_ERROR()`
  check; those still route through the macro, so the hook fires. Sites that set an
  error and return a C result without going through the macro (API-boundary
  errors) are outside the interpreter loop and out of scope.
- **Classification vs. `runtimeError` divergence:** the shim must use the same
  `FIBER_TRY` chain condition as `runtimeError` so "uncaught" matches reality; the
  plan verifies the shim against the upstream walk.
