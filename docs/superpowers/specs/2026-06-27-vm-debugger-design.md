# Source-level interactive debugger for wren-rs

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan

## Goal

Provide source-level interactive debugging for Wren scripts running in wren-rs:
breakpoints, step over/into/out, inspect locals/upvalues/fibers, and a runnable
stack trace — driven from an editor (VS Code / Neovim / Zed) over the Debug
Adapter Protocol (DAP).

## Architectural constraints

wren-rs is **not** a Rust VM. The Rust side is a compiler frontend; execution
happens inside the bundled upstream C VM (`ext/wren`) over FFI. The C VM has
**no debug-hook API** — `wren_debug.c` only does developer-facing dumps
(bytecode disassembly, stack traces), not source-level stepping.

Two facts make this tractable anyway:

1. The repo **already patches `wren_vm.c` at build time** (`patch_wren_vm_c` in
   `crates/wren-core/build.rs` copies it to `OUT_DIR` and applies string-replace
   patches guarded by assertions). Adding a debug-hook patch is the same pattern
   already in use, not a new class of maintenance burden.
2. The interpreter loop has a single chokepoint: the `DISPATCH()` macro / `loop:`
   label in `runInterpreter` (`crates/.../ext/wren/src/vm/wren_vm.c`). An existing
   `DEBUG_TRACE_INSTRUCTIONS()` macro is already wired into both dispatch variants
   (computed-goto and switch). A new `DEBUG_HOOK()` slots in beside it.
3. Each frame exposes `closure->fn->debug->sourceLines` (an `IntBuffer` mapping
   each bytecode offset to a source line) — the ip→line data a line debugger needs.

## Architecture

Three layers, mirroring how `wren-lsp` relates to `wren-core`:

```
wren-dap (new bin crate)      ← DAP server: JSON-over-stdio/socket, editor-facing
   │  depends on
wren-core  "debug" feature    ← Debug core: breakpoints, stepping, state inspection,
   │                             debug-info registry, FFI hook glue
ext/wren  (patched at build)  ← DEBUG_HOOK() in the interpreter loop
```

All debug-related code sits behind a **`debug` cargo feature** on `wren-core`.
Default builds compile neither the hook patch nor the debug module, so non-debug
users pay zero cost. The build-time C patch is applied only when
`CARGO_FEATURE_DEBUG` is set (checked in `build.rs`).

## Component 1 — The C hook patch

Added to `patch_wren_vm_c` as one more string-replace patch with an assertion,
applied only when the `debug` feature is enabled:

- A global `static WrenDebugHookFn wrenDebugHook = NULL;` and a setter
  `void shimSetDebugHook(WrenDebugHookFn fn)` so the Rust side can install it.
- A `DEBUG_HOOK()` macro inserted next to `DEBUG_TRACE_INSTRUCTIONS()` in **both**
  dispatch variants. When `wrenDebugHook != NULL` it calls back into Rust with
  `(WrenVM* vm, ObjFiber* fiber, uint8_t* ip, CallFrame* frame)`.

This is the entire C surface area. The per-instruction FFI call exists **only
while a session is attached**; line-boundary gating in C is a later optimization,
not required for v1. The patch's anchor string is guarded by `assert_ne!` so an
upstream `ext/wren` bump that moves the anchor fails loudly at build time.

## Component 2 — Threading & pause model

`wrenInterpret` runs synchronously on its calling thread. The model:

- **VM thread:** when the hook fires and decides to stop, it does *not* return.
  It parks in a command loop *inside the hook*, servicing debug requests and
  returning only on a `Continue` / `Step*` command. Because it is still on the VM
  thread with the live C `CallFrame` in scope, **all C-state reads happen here**,
  which keeps FFI access sound (no cross-thread access to VM internals).
- **DAP thread:** owns the socket. Translates DAP requests → internal
  `DebugCommand`, sends them over a channel to the parked VM thread, and relays
  responses back as DAP events/responses.
- **Shared state:** the breakpoint table lives behind a `Mutex` that the hook
  reads on each line; commands flow VM↔DAP over channels (e.g. `crossbeam` or
  `std::sync::mpsc` + condvar).

This is the classic in-process debugger pattern.

## Component 3 — Rich debug info (compiler advantage)

The C `FnDebug` stores only the function name and a line table — it discards
**local variable names**. But the Rust frontend still has them. The serializer
emits a Rust-side `DebugInfo` table per function — local/upvalue names, scope
ip-ranges, and the line table — into a registry keyed by a stable function id
(or `ObjFn` pointer captured at load). The hook maps `frame → function →
DebugInfo` to name stack slots. This effectively gives Wren DWARF-like debug
info it never had.

## Component 4 — Breakpoints & stepping

- **Breakpoints:** a line-keyed set per source module. On each line the hook
  compares the current line (`sourceLines[ip - fn->code]`) against the set.
- **Step over / into / out:** tracked via `fiber->numFrames` (call depth) plus
  the last-stopped line:
  - *over* — stop when the line changes at depth ≤ the start depth
  - *into* — stop when the line changes at any depth
  - *out* — stop when depth < the start depth
- **Inspection** (serviced in the parked command loop):
  - stack trace — walk `fiber->frames[0..numFrames]`, name each via `DebugInfo`,
    line via `sourceLines`
  - scopes/variables — stack slots between `frame->stackStart` and the frame's
    top, named via `DebugInfo`, values rendered through existing value-formatting

New shim FFI functions (in `csrc/shim.c`) expose: frame count, per-frame
function + ip, and slot value access, all called only from inside the hook on the
VM thread.

## Component 5 — wren-dap crate

A new binary crate (sibling of `wren-lsp`) implementing the DAP server:

- launch / attach, `setBreakpoints`, `configurationDone`
- `continue`, `next` (step over), `stepIn`, `stepOut`, `pause`
- `stackTrace`, `scopes`, `variables`, `threads` (fibers as DAP threads)
- `stopped` / `terminated` / `exited` events
- exception-on-error: surface a Wren runtime error as a DAP `stopped` (reason
  `exception`) so the user lands on the failing line with state intact

## Testing strategy

- **Core, no DAP:** unit tests (gated on the `debug` feature) that install a
  hook, set a breakpoint, run a script, assert it pauses at the expected line,
  read a local, and resume. This proves the hard parts before any protocol code.
- **DAP layer:** drive the server with scripted JSON request/response sequences,
  in the style of the existing `wren-lsp` tests.
- **Build guard:** the C patch's anchor assertion fails the build loudly if an
  `ext/wren` upgrade moves it.

## Phasing (YAGNI)

1. **Hook + minimal core** — breakpoint, continue, stack trace + line. Prove
   pause/resume in a unit test. No DAP yet.
2. **Inspection + stepping** — frames, locals via `DebugInfo`, step over/into/out.
3. **`wren-dap` crate** — launch/attach, breakpoints, stepping, scopes/variables,
   exception-on-error.
4. **Later / maybe** — conditional breakpoints; watch / `evaluate` (compiling a
   snippet in a frame's context — the genuinely hard one, deliberately deferred).

## Explicitly out of scope (for now)

- Expression evaluation / watch (phase 4 at earliest).
- A GDB Remote Serial Protocol stub — considered and rejected: GDB's
  memory/register model maps poorly onto a dynamic bytecode VM, and DAP gives
  better editor UX. The debug core is protocol-agnostic, so an RSP adapter could
  be added later if ever wanted.
- Line-boundary gating of the hook in C (perf optimization), since the hook only
  runs during an active session.
