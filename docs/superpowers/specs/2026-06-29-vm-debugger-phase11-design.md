# Phase 11 — attach (TCP debug-server)

**Date:** 2026-06-29
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–10 (debugger + `wren-dap` + VS Code + inspection + evaluate +
conditional bp/logpoints/pause + exception-on-error + multi-file/module
breakpoints + fibers-as-threads, latest merge `f29a210`).

## Goal

Let an editor debug a wren program over a **TCP** connection that the CLI hosts,
via the DAP `attach` request. `wren --inspect=PORT script.wren` opens a DAP
server, waits for the editor to connect, binds the debugger to the VM, runs the
script under the debugger, and on disconnect **detaches** and lets the script run
to completion. The final slice of roadmap group **D**.

## Roadmap context

Group **D** = the remaining large debugger capabilities: Phase 9 (multi-file ✅),
Phase 10 (fibers-as-threads ✅), and **Phase 11 — attach** (this). This completes
the debugger roadmap.

## Why this is the natural realization

wren-rs has no standalone long-running host process; the only way to debug today
is the `launch` path, where the `wren-dap` adapter (over stdio) **spawns** the VM
and runs `interpret`. "Attach" inverts ownership: a host already running the VM
exposes the debugger and the editor connects to it. The concrete, testable host
is the **CLI** in an `--inspect` mode. This reuses all existing DAP machinery
(breakpoints, conditions/logpoints, exceptions, fibers-as-threads, inspection);
only three things are new: the **transport** (TCP), the **trigger** (`attach`
instead of `launch`), and the **disconnect semantics** (detach vs. kill).
`server::run` is already generic over `reader: impl BufRead` /
`writer: impl Write + Send + 'static`, so TCP slots in without a transport rewrite.

## Scope

In scope:
- A TCP transport for the DAP server (accept one client, run the server over the
  socket).
- A `ServerMode` so `run` handles either `Launch` (program from the `launch`
  request, stdio — today's behavior) or `Attach { program }` (program preset by
  the host).
- The DAP `attach` request: run the preset program under the debugger.
- `disconnect` in attach mode: detach the hook and let the VM run to completion.
- A CLI `--inspect[=port]` mode that hosts the TCP DAP server for a script.

Out of scope (deferred):
- Attaching to a VM already mid-`interpret` on another thread (concurrent attach)
  — not meaningful for the single-shot interpret model.
- TLS / authentication on the socket (localhost dev tool; documented).
- Multiple simultaneous client connections (one client at a time).
- A `--inspect`-without-wait variant (this phase always waits for the client
  before running; a non-waiting variant can be added later).

## Constraints

- **No C VM patch.** The new `Detach` handle + its hook check live behind the
  `debug` feature; feature-off builds stay byte-identical (no `build.rs`/
  `wren_vm.c` change).
- All debug runtime code stays behind the `debug` feature.
- The parked-hook model is unchanged: the hook still fires on the VM thread and
  parks there; the DAP server threads service commands. Attach only changes how
  the server is reached (TCP) and triggered (`attach`).
- Backward-compatible: the stdio `launch` path is unchanged (`main.rs` passes
  `ServerMode::Launch`); all Phase 1–10 tests pass unchanged.
- No new runtime dependencies (`std::net::TcpListener`/`TcpStream` only).

## Component 0 — TCP transport (`wren-dap`)

A thin helper in `wren-dap`:

```rust
pub fn serve_tcp(addr: std::net::SocketAddr, program: String) -> std::io::Result<()>
```

- Bind a `TcpListener` to `addr`; log the bound address; `accept()` one
  connection (blocking — this is the "wait for the editor" behavior).
- `let reader = BufReader::new(stream.try_clone()?); let writer = stream;` — both
  halves of the same `TcpStream`. `TcpStream` is `Send`, satisfying `run`'s
  `Write + Send + 'static` bound.
- Call `server::run(reader, writer, ServerMode::Attach { program })`.
- Return when the session ends (client disconnect / program termination).

Binding to port 0 yields an OS-assigned ephemeral port (used by tests); the bound
`local_addr()` is returned/logged so a caller can discover it.

## Component 1 — `ServerMode` + the `attach` request (`wren-dap`)

`server::run` gains a third parameter:

```rust
pub enum ServerMode {
    Launch,                 // program comes from the `launch` request (stdio)
    Attach { program: String }, // program preset by the host (TCP)
}
pub fn run(reader: impl BufRead, writer: impl Write + Send + 'static, mode: ServerMode)
```

- `main.rs` (stdio) calls `run(reader, writer, ServerMode::Launch)` — unchanged
  behavior.
- The `"attach"` request handler: respond success, then start the VM on the
  **preset** `program` (the same spawn-and-interpret path `launch` uses, via the
  driver's `Launch { program }` command). The `launch` request remains handled in
  `Launch` mode. (Both modes share the driver; only which request triggers the
  run differs.)
- Capabilities (`initialize`) are unchanged — DAP has no attach capability; the
  adapter simply accepts the `attach` command.

## Component 2 — detach-on-disconnect lifecycle (`wren-core` + `wren-dap`)

A cloneable detach signal (mirrors `Pause`), in `wren-core` behind `debug`:

```rust
#[derive(Clone)]
pub struct Detach(Arc<AtomicBool>);
impl Detach {
    pub fn new() -> Self;
    pub fn request(&self);          // store(true)
    pub(crate) fn taken(&self) -> bool; // load()  (a sticky flag — not consumed)
}
```

- `DebugHook` holds a clone; the line hook and error hook check `detach.taken()`
  at the **top** of the trampoline and return immediately when set (no stop, no
  fiber enumeration, no command service). Threaded through `new_with_handles`
  like `Pause`/`ExceptionFilters` (a fourth handle), with `new_with_breakpoints`
  supplying a fresh `Detach`.
- DAP `disconnect` in **attach** mode: set `Detach`, then resume the VM (send
  `Continue`) so a parked program unblocks and the rest runs unhooked to
  completion; the server's read loop then exits and `serve_tcp` returns. In
  `Launch` mode `disconnect` keeps today's behavior (the spawned VM is abandoned
  on process exit).
- The `Detach` handle is created in `run()` and shared into the driver/launch
  (threaded to `new_with_handles`) and kept by the reader thread for the
  `disconnect` arm — exactly the `Pause` sharing pattern.

## Component 3 — CLI `--inspect[=port]` (`wren-cli`)

- Parse `--inspect` or `--inspect=PORT` from the args before the normal run path.
  `--inspect` with no port uses a default (`4711`).
- In inspect mode: resolve the script path (as today) and call
  `wren_dap::serve_tcp(("127.0.0.1", port).into(), script_path)`; print the
  listening address so the user knows where to point the editor; block until the
  session ends; exit.
- Non-inspect runs are unchanged (`vm.interpret(...)` directly).
- `wren-cli` gains a dependency on `wren-dap` (with the `debug` feature) for the
  inspect path; the normal run path is unaffected.

## Error handling

- Bind failure (port in use) → the CLI prints a clear error and exits non-zero;
  `serve_tcp` returns the `io::Error`.
- Client disconnects mid-session → the server read loop hits EOF; in attach mode
  this is treated as `disconnect` (detach + run to completion); `serve_tcp`
  returns `Ok`.
- A missing script file → the existing CLI file-read error path (before binding).
- The `Detach` check is a single atomic load at the hook top — negligible cost,
  and only active under `--features debug`.

## Testing strategy

- **wren-dap TCP attach e2e:** bind `127.0.0.1:0` in-test; spawn the server over
  the accepted socket with a fixture program in `ServerMode::Attach`; connect a
  client `TcpStream`; drive the real DAP attach handshake over TCP —
  `initialize` → `setBreakpoints` → `configurationDone` → `attach` → expect a
  `stopped` at the breakpoint → `continue` → `terminated`. Asserts the whole
  attach path works over a real socket.
- **Disconnect-detaches e2e:** attach, stop at a breakpoint, send `disconnect`;
  assert the server returns and (via a fixture that prints after the breakpoint
  line) the program ran to completion rather than being killed at the stop.
- **CLI:** a light test that `--inspect=0` (or the flag parser) selects the
  inspect path and binds a port without running the script inline (the full
  editor flow is covered by the wren-dap TCP e2e).
- **Regression:** the stdio `launch` e2e tests + full `cargo test --workspace`
  (feature off, byte-identical) + feature-on green; all Phase 1–10 behavior
  unchanged.

## Open risks

- **`TcpStream` split:** the reader uses `stream.try_clone()` so the read loop and
  the writer (shared `Arc<Mutex<…>>` inside `run`) operate on independent handles
  to the same socket; both are `Send`. The plan verifies the clone + the
  `Write + Send + 'static` bound are satisfied.
- **Detach race:** `disconnect` sets `Detach` then resumes. If the VM is parked,
  the resume unblocks it and the hook sees the flag on its next instruction and
  no-ops thereafter. If the VM is between instructions, the next hook fire sees
  the flag. Either way the program continues unhooked; the flag is sticky (never
  consumed), so there is no missed-wakeup window.
- **One client at a time:** `serve_tcp` accepts a single connection; a second
  connection attempt waits/!is refused until the first ends. Acceptable for a
  localhost dev tool; documented.
- **CLI ↔ wren-dap dependency direction:** `wren-cli` already depends on
  `wren-core`; adding a `wren-dap` dependency (which also depends on `wren-core`)
  introduces no cycle. The inspect path is gated so a non-debug CLI build is
  unaffected.
