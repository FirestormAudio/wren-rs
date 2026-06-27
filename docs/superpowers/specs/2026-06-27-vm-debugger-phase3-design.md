# Phase 3 — `wren-dap` (Debug Adapter Protocol server)

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phase 1 (`67ce282`) + Phase 2 (`daf1708`) — the `wren-core` debug core behind the `debug` feature.

## Goal

A `wren-dap` binary that speaks the Debug Adapter Protocol (DAP) over stdio so a
DAP client can launch a Wren script, set line breakpoints, hit them, inspect the
call stack and in-scope variables, step (over/into/out), continue, and see
program output. The deliverable is the adapter binary, verified by scripted DAP
request/response tests. No editor extension in this phase.

## Scope

In scope:
- Launch a single `.wren` file and run it under the debugger.
- Line breakpoints, set dynamically via DAP `setBreakpoints`.
- `stopped` on breakpoint; call stack; scopes → variables (in-scope locals with
  rendered values from Phase 2).
- Step over / into / out; continue.
- Program output (`System.print`) streamed as DAP `output` events.
- Clean termination (`terminated` / `exited`).

Out of scope (deferred):
- `attach` (connect to an already-running VM); only `launch`.
- `pause`/interrupt of a running program.
- Conditional / function / data / exception breakpoints; watch / `evaluate` / REPL.
- Multi-file / imported-module breakpoints (single launched source only).
- Fibers-as-threads (a single static DAP thread is reported).
- VS Code extension packaging.

## Constraints

- New crate `crates/wren-dap` (binary + lib), added to the workspace. It depends
  on `wren-core` (with `features = ["debug"]`) and `serde` / `serde_json`.
  Following the `wren-lsp` precedent, external deps are fine in this crate; only
  `wren-core` remains std-only.
- Synchronous, thread-based I/O (no async runtime) — matches the blocking,
  thread-based `DebugSession`.
- Hand-rolled DAP message types: only the requests/responses/events this phase
  uses are modeled, with `serde`.
- The one change to `wren-core` (shared breakpoints) stays behind the existing
  `debug` feature and preserves the current `DebugSession::new` behavior.

## Component 0 — Debug-core prerequisite: dynamic breakpoints

Today `DebugHook.breakpoints` is a plain owned `HashSet<i32>` fixed at
`DebugSession::new()`. DAP sets and updates breakpoints dynamically (including
mid-session). Introduce a standalone, cloneable breakpoint handle so the update
path is decoupled from `DebugSession` ownership (the DAP driver thread owns the
`DebugSession`, but the *reader* thread must be able to update breakpoints):

- `pub struct Breakpoints(Arc<Mutex<HashSet<i32>>>)` — `Clone`, with
  `Breakpoints::new(HashSet<i32>) -> Self`, `set(&self, HashSet<i32>)` (replace
  under the lock), and an internal `contains(line) -> bool` the hook uses.
- `DebugHook` holds a `Breakpoints` clone; the hook calls `contains` on each line
  (the existing `bp_hit` check).
- `DebugSession::new` changes to
  `new(breakpoints: Breakpoints) -> (DebugSession, DebugHook)` and stores a clone
  of the handle. A convenience `DebugSession::with_lines(HashSet<i32>)` preserves
  the old call shape for existing Phase 1/2 tests (it builds a `Breakpoints`
  internally). Any code path that needs to update breakpoints at runtime holds
  its own `Breakpoints` clone and calls `set` — no `DebugSession` reference
  required.

This is behind the `debug` feature. Lock contention is negligible (one short
critical section per executed line during a debug session, which already runs
unoptimized).

## Component 1 — Crate skeleton + message codec

`crates/wren-dap`:
- `Cargo.toml` — `[[bin]] name = "wren-dap"`, `[lib] name = "wren_dap"`; deps
  `wren-core { features = ["debug"] }`, `serde { features = ["derive"] }`,
  `serde_json`.
- `src/codec.rs` — read/write DAP messages over a `BufRead`/`Write`:
  `Content-Length: N\r\n\r\n<json>` framing. `read_message(&mut impl BufRead)
  -> io::Result<Option<serde_json::Value>>` (None on EOF) and
  `write_message(&mut impl Write, &serde_json::Value) -> io::Result<()>`.
- `src/protocol.rs` — serde structs/enums for the DAP subset (see Component 3),
  plus a monotonic `seq` counter for outgoing messages.

The codec is independently unit-testable (frame a known message, round-trip it).

## Component 2 — Threading & orchestration

Three threads coordinate through channels and a shared, mutex-guarded stdout
writer:

- **Reader thread** (`src/main.rs` loop): reads DAP messages from stdin via the
  codec. Config-time/stateless requests it answers directly:
  `initialize` (reply capabilities, then emit `initialized`), `setBreakpoints`
  (call `set` on its `Breakpoints` handle clone + reply `verified`), `threads`
  (reply the single static thread), `disconnect` (reply, then shut down). Stop-dependent
  requests (`stackTrace`, `scopes`, `variables`, `continue`, `next`, `stepIn`,
  `stepOut`) and `launch`/`configurationDone` are forwarded to the driver over a
  channel.
- **Driver thread** (`src/session.rs`): owns the `DebugSession` and the
  RUNNING ⇆ PAUSED state machine.
  - On `launch`: spawn the VM thread; transition to RUNNING.
  - RUNNING: block on `DebugSession::wait_stopped()`. `Some(line)` → emit
    `stopped { reason, threadId: 1, line }`, go to PAUSED. `None` → emit
    `terminated` (and `exited`), finish.
  - PAUSED: drain forwarded requests, servicing each via `DebugSession`
    (`stack_trace`, `locals`) and replying; on `continue`/`next`/`stepIn`/
    `stepOut`, call the matching `DebugSession` method and return to RUNNING.
- **VM thread** (`src/session.rs`): `CWrenVm::new(write_fn)` with a `write_fn`
  that emits `output { category: "stdout", output: text }`; `attach_debugger`;
  `interpret(module, source)`; `detach_debugger`.

Ordering is sound: a DAP client only issues `stackTrace`/`variables` after a
`stopped` event, by which time the driver is in PAUSED draining its channel.
`setBreakpoints` arriving while RUNNING is handled entirely on the reader thread
(it just updates the shared `Mutex` set the hook reads), so it needs no driver
coordination.

All outgoing messages (responses + events from any thread) go through one
`Arc<Mutex<Box<dyn Write + Send>>>` (or a dedicated writer channel) so frames
never interleave.

## Component 3 — DAP message surface (modeled subset)

Requests: `initialize`, `setBreakpoints`, `configurationDone`, `launch`,
`threads`, `stackTrace`, `scopes`, `variables`, `continue`, `next`, `stepIn`,
`stepOut`, `disconnect`.
Events: `initialized`, `stopped`, `continued`, `output`, `terminated`, `exited`.

`initialize` response capabilities advertise only what we support:
`supportsConfigurationDoneRequest: true`. (No conditional breakpoints,
no `supportsEvaluateForHovers`, etc.)

`launch` arguments: a `program` field (path to the `.wren` file). The adapter
reads the file, derives a module name (the file stem), and runs it. The
`Breakpoints` handle is created at startup (so `setBreakpoints` works before
`launch`); on `launch` the driver builds the `DebugSession` from that same
handle, while the reader thread keeps its own clone for later updates.

## Component 4 — Data mapping

- **Threads:** one thread, `{ id: 1, name: "main" }`.
- **Breakpoints:** `setBreakpoints` gives `{ source, breakpoints: [{line}] }`.
  The single launched source's lines become the shared set
  (`Breakpoints::set`). Response echoes each as `{ verified: true,
  line }`. Breakpoints in any other source are accepted but `verified: false`.
- **stackTrace:** `DebugSession::stack_trace()` → `stackFrames`, each
  `{ id: displayIndex, name, line, column: 0, source: <launched file> }`. `id`
  is the frame's display index (0 = innermost), reused as the `frameId` for
  `scopes`.
- **scopes:** for a `frameId`, return one scope
  `{ name: "Locals", variablesReference: frameId + 1, expensive: false }`
  (offset by 1 so the reference is non-zero; 0 means "no children" in DAP).
- **variables:** decode `variablesReference - 1` → frame index →
  `DebugSession::locals(frameIndex)` → `[{ name, value, variablesReference: 0 }]`
  (leaf values; Phase 2 already rendered them as strings).
- **output:** VM `write_fn` text → `output { category: "stdout", output }`.
- **stopped reason:** `"breakpoint"` for a breakpoint hit, `"step"` after a step
  request completes. (The driver knows which resume kind it last issued.)

## Error handling

- Malformed/over-long frames or JSON parse errors on stdin: log to stderr and
  send a DAP error response if a `seq`/`command` is recoverable, else continue.
- A request that arrives in the wrong state (e.g. `stackTrace` while RUNNING):
  the driver queues it; since clients don't do this, a queued request is simply
  serviced when PAUSED is next entered. A `disconnect` at any time tears down:
  detach the debugger, let the VM thread finish or drop, exit.
- A Wren compile error on `launch`: emit an `output` (category `"stderr"`) with
  the diagnostic and a `terminated` event; the `launch` response carries
  `success: false`.

## Testing strategy

- **Codec unit tests:** frame a message and round-trip it; reject a missing
  `Content-Length`; handle a split read.
- **Mapping unit tests:** `variablesReference` ⇆ frame index; breakpoint
  verified/unverified selection.
- **End-to-end scripted test (in-process):** a harness that pipes a scripted
  sequence of DAP request bytes through the server's message loop (stdin/stdout
  replaced by in-memory pipes) and asserts the ordered responses/events against
  a fixture `.wren` file: `initialize` → `setBreakpoints` → `configurationDone`
  → `launch` → `stopped(breakpoint)` → `stackTrace` → `scopes` → `variables`
  (assert a known local + value) → `next` → `stopped(step)` → `continue` →
  `output` → `terminated`. This mirrors how `wren-lsp` tests drive its server.
- **Regression:** full `cargo test --workspace` stays green; the `wren-core`
  shared-breakpoints change keeps the existing Phase 1/2 debug tests passing.

## Open risks

- **`wait_stopped()` vs request interleaving:** the driver is single-owner of
  `DebugSession`, so no two threads touch its channels concurrently. The reader
  thread only ever calls `Breakpoints::set` on its own handle clone (a shared
  `Mutex`, independent of the `DebugSession` command channel). This separation is
  what keeps the model race-free; the plan must preserve it.
- **Terminate vs in-flight requests:** when the program ends, `wait_stopped()`
  returns `None`. Any forwarded request still queued is answered with a benign
  empty/`success: false` response after `terminated`.
- **Module/source path mapping:** single-file MVP keys breakpoints to the one
  launched source by line only; the `source` field in responses echoes the
  launched path. Multi-source correctness is explicitly out of scope.
