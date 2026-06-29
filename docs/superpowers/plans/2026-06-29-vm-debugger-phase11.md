# VM Debugger Phase 11 — attach (TCP debug-server) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let an editor attach to a wren program over TCP via the DAP `attach` request — `wren --inspect=PORT script.wren` hosts a DAP server, binds the debugger, and on disconnect detaches and runs the script to completion.

**Architecture:** Reuse all existing DAP machinery; add (1) a `Detach` signal in `wren-core` the hook checks, (2) a `ServerMode` so `run` handles `attach` (program preset) as well as `launch`, plus disconnect-detaches, (3) a `serve_tcp` transport, (4) a CLI `--inspect` mode that hosts it. `server::run` is already generic over reader/writer, so TCP slots in unchanged.

**Tech Stack:** Rust (`wren-core`, `wren-dap`, `wren-cli`), DAP over stdio/TCP, `std::net`.

## Global Constraints

- **No C VM patch.** The `Detach` handle + hook check live behind the `debug` feature; feature-off builds stay byte-identical (`cargo build -p wren-core` unchanged).
- All debug runtime code stays behind the `debug` feature.
- The parked-hook model is unchanged; attach only changes transport (TCP) + trigger (`attach`) + disconnect (detach vs. kill).
- Backward-compatible: the stdio `launch` path is unchanged (`main.rs` passes `ServerMode::Launch`); all Phase 1–10 tests pass unchanged.
- No new runtime dependencies beyond `std::net`. Default port `4711`. One client at a time. Always waits for the client before running.
- IMPORTANT: signature-changing tasks must run the FULL suite (`cargo test -p <crate>` / `--workspace`), not just `--lib` or a single filter — integration-test targets are not compiled by `--lib`.

---

## File Structure

- `crates/wren-core/src/vm/debug.rs` — `Detach` handle, `DebugHook.detach`, the two hook checks, `new_with_handles` 4th param.
- `crates/wren-core/src/vm/mod.rs` — re-export `Detach` (gated).
- `crates/wren-dap/src/server.rs` — `ServerMode`, `run` signature, the `attach` arm, disconnect-detaches, `Detach` creation/threading.
- `crates/wren-dap/src/session.rs` — `DriverCommand::Detach`, `spawn_driver`/`launch` take `Detach`, the driver Detach arm; `serve_tcp`.
- `crates/wren-dap/src/main.rs` — pass `ServerMode::Launch`.
- `crates/wren-dap/tests/dap_e2e.rs` + fixtures — migrate `run` callers; attach + disconnect-detaches e2e; TCP e2e.
- `crates/wren-cli/src/main.rs` + `crates/wren-cli/Cargo.toml` — `--inspect` mode + optional `wren-dap` dep / `inspect` feature.
- `crates/wren-dap/README.md`, `editors/vscode/README.md` — docs.

---

## Task 1: `Detach` handle + hook check (core, behavior-preserving)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-core/src/vm/mod.rs`
- Modify: `crates/wren-dap/src/session.rs` (one call-site: `launch` passes `Detach::new()`)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct Detach(Arc<AtomicBool>)` with `new()`, `request(&self)`, `pub(crate) taken(&self) -> bool`, `Clone`, `Default`; `DebugHook.detach: Detach`; `new_with_handles(breakpoints, pause, exc_filters, detach)`; the hook returns early when `detach.taken()`.

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn detach_makes_the_hook_stop_firing() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\nvar c = 3\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let detach = Detach::new();
        let (session, hook) =
            DebugSession::new_with_handles(bps, Pause::new(), ExceptionFilters::new(), detach.clone());
        // Request detach up front: the breakpoint must NOT stop; the program runs through.
        detach.request();
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => { stops += 1; session.resume(); }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "a detached hook must not stop");
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug --lib detach_makes_the_hook_stop_firing`
Expected: FAIL — `Detach` undefined; `new_with_handles` takes 3 args.

- [ ] **Step 3: Add `Detach` (near `Pause`)**

```rust
/// A sticky detach signal. When set, the debug hook stops firing entirely, so
/// the program runs to completion unobserved. Shared like [`Pause`].
#[derive(Clone)]
pub struct Detach(Arc<std::sync::atomic::AtomicBool>);

impl Detach {
    pub fn new() -> Self {
        Detach(Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }
    /// Request detach (sticky — never cleared).
    pub fn request(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Whether detach has been requested (a non-consuming load).
    pub(crate) fn taken(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for Detach {
    fn default() -> Self {
        Self::new()
    }
}
```

- [ ] **Step 4: Add the field + thread through the constructors**

Add to `DebugHook` (after `error_value`):

```rust
    /// Sticky detach signal; when set the hook returns immediately.
    detach: Detach,
```

Update the constructors:

```rust
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
        Self::new_with_handles(breakpoints, Pause::new(), ExceptionFilters::new(), Detach::new())
    }

    pub fn new_with_handles(
        breakpoints: Breakpoints,
        pause: Pause,
        exc_filters: ExceptionFilters,
        detach: Detach,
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
                threads: Vec::new(),
                frame_table: HashMap::new(),
                next_frame_id: 0,
                warned_lines: HashSet::new(),
                pause,
                exc_filters,
                error_value: None,
                detach,
            },
        )
    }
```

- [ ] **Step 5: Check `detach` at the top of both hooks**

In `debug_hook_trampoline`, immediately after `let Some(hook) = guard.as_mut() else { return };`, add:

```rust
        if hook.detach.taken() {
            return;
        }
```

In `debug_error_hook_trampoline`, in the same spot (after `let Some(hook) = guard.as_mut() else { return };`, before the `exc_filters.snapshot()`), add the identical check.

- [ ] **Step 6: Re-export + update the one external caller**

In `crates/wren-core/src/vm/mod.rs`, add `Detach` to the gated `pub use self::debug::{…}` line (verify the exact existing list; insert `Detach` alphabetically).

In `crates/wren-dap/src/session.rs`, the `launch` function calls `DebugSession::new_with_handles(breakpoints.clone(), pause.clone(), exc_filters.clone())` — add a fourth argument `wren_core::vm::Detach::new()` (a throwaway for now; Task 2 threads the shared one):

```rust
    let (session, hook) = DebugSession::new_with_handles(
        breakpoints.clone(),
        pause.clone(),
        exc_filters.clone(),
        wren_core::vm::Detach::new(),
    );
```

- [ ] **Step 7: Run the test + regression**

Run: `cargo test -p wren-core --features debug --lib detach_makes_the_hook_stop_firing` → PASS
Run: `cargo test -p wren-core --features debug` → all PASS (FULL suite incl. integration tests)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core crates/wren-dap/src/session.rs
git commit -m "feat(debug): Detach handle — hook stops firing when set"
```

---

## Task 2: `ServerMode` + `attach` request + detach-on-disconnect (wren-dap)

**Files:**
- Modify: `crates/wren-dap/src/server.rs`, `crates/wren-dap/src/session.rs`, `crates/wren-dap/src/main.rs`
- Modify: `crates/wren-dap/tests/dap_e2e.rs` (migrate `run` callers + add e2e)
- Create: `crates/wren-dap/tests/fixtures/attach_prog.wren`
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `Detach` (Task 1).
- Produces: `pub enum ServerMode { Launch, Attach { program: String } }`; `run(reader, writer, mode)`; `DriverCommand::Detach`; `spawn_driver`/`launch` take a `Detach`; the `attach` request runs the preset program; `disconnect` in attach mode detaches + completes.

- [ ] **Step 1: Create the fixture**

Create `crates/wren-dap/tests/fixtures/attach_prog.wren`:

```wren
var a = 1
System.print("before")
System.print("after")
```

- [ ] **Step 2: Write the failing e2e tests**

Add to `crates/wren-dap/tests/dap_e2e.rs` (in-memory pipe harness, `ServerMode::Attach`):

```rust
#[test]
fn attach_request_runs_preset_program_and_stops() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let prog = fixture("attach_prog.wren");
    let prog_for_server = prog.clone();
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Attach { program: prog_for_server });
    });
    let mut client = to_server.clone();
    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    // attach (no program in args — it is preset on the server side)
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut stopped = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" { break; }
    }
    assert!(stopped, "attach should run the preset program and stop at the breakpoint");
    to_server.close();
    server.join().unwrap();
}

#[test]
fn disconnect_in_attach_detaches_and_runs_to_completion() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let prog = fixture("attach_prog.wren");
    let prog_for_server = prog.clone();
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Attach { program: prog_for_server });
    });
    let mut client = to_server.clone();
    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut saw_after = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            // Disconnect while stopped: the program should detach and finish (printing "after").
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"disconnect","arguments":{}}))).unwrap();
        }
        if m["event"] == "output" && m["body"]["output"].as_str().unwrap_or("").contains("after") {
            saw_after = true;
        }
        if m["event"] == "terminated" { break; }
    }
    assert!(saw_after, "after disconnect the program should run to completion (print \"after\")");
    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 3: Add `ServerMode` + change `run`'s signature**

In `crates/wren-dap/src/server.rs`:

```rust
/// How the DAP server obtains the program to debug.
pub enum ServerMode {
    /// Program comes from the `launch` request (stdio adapter).
    Launch,
    /// Program is preset by the host; the `attach` request triggers the run (TCP).
    Attach { program: String },
}

pub fn run(mut reader: impl BufRead, writer: impl Write + Send + 'static, mode: ServerMode) {
    // …existing setup…
}
```

- [ ] **Step 4: Create + thread the shared `Detach`; wire the `attach` arm + disconnect**

In `run()`, create the detach handle next to `pause`/`exc_filters` and pass it into `spawn_driver`:

```rust
    let detach = wren_core::vm::Detach::new();
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone(), pause.clone(), exc_filters.clone(), registry.clone(), detach.clone());
```

Track whether we are in attach mode and the preset program:

```rust
    let attach_program = match &mode { ServerMode::Attach { program } => Some(program.clone()), ServerMode::Launch => None };
```

Add an `"attach"` request arm (mirrors `launch`, uses the preset program):

```rust
            "attach" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if let Some(program) = attach_program.clone() {
                    let _ = driver.send(DriverCommand::Launch { program });
                }
            }
```

Change the `"disconnect"` arm so attach mode detaches + completes:

```rust
            "disconnect" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if attach_program.is_some() {
                    let _ = driver.send(DriverCommand::Detach);
                } else {
                    let _ = driver.send(DriverCommand::Disconnect);
                }
                break;
            }
```

- [ ] **Step 5: Add `DriverCommand::Detach` + the driver arm + `Detach` params**

In `crates/wren-dap/src/session.rs`, add the variant:

```rust
    Detach,
```

Change `spawn_driver` and `launch` to take a `Detach`, and pass it to `new_with_handles`:

```rust
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints, pause: Pause, exc_filters: ExceptionFilters, registry: ModuleRegistry, detach: Detach) -> Sender<DriverCommand> {
    // …capture `detach` in the thread closure; pass `&detach` to launch in the Launch arm…
}

fn launch(writer: &Writer, seq: &Arc<Seq>, breakpoints: &Breakpoints, pause: &Pause, exc_filters: &ExceptionFilters, registry: &ModuleRegistry, detach: &Detach, program: &str) -> DebugSession {
    // …
    let (session, hook) = DebugSession::new_with_handles(breakpoints.clone(), pause.clone(), exc_filters.clone(), detach.clone());
    // …
}
```

(Remove the throwaway `wren_core::vm::Detach::new()` from Task 1 — `launch` now receives the shared handle.)

Add the `Detach` driver arm (set the flag, resume the parked VM, pump to completion, then end):

```rust
                DriverCommand::Detach => {
                    detach.request();
                    if let Some(s) = session.as_ref() {
                        s.resume();
                        run_until_stop(&writer, &seq, s);
                    }
                    break;
                }
```

Import `Detach` in `session.rs` alongside `Pause`/`ExceptionFilters`.

- [ ] **Step 6: Migrate every `run` caller to pass a `ServerMode`**

`crates/wren-dap/src/main.rs`:

```rust
fn main() {
    let reader = BufReader::new(stdin().lock());
    wren_dap::server::run(reader, stdout(), wren_dap::server::ServerMode::Launch);
}
```

In `crates/wren-dap/tests/dap_e2e.rs`, EVERY existing call `wren_dap::server::run(BufReader::new(si), so)` becomes `wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch)`. (Grep `server::run(` across the test file and update each — there are ~15.)

- [ ] **Step 7: Run the tests + suites**

Run: `cargo test -p wren-dap --test dap_e2e attach_request_runs_preset_program_and_stops` → PASS
Run: `cargo test -p wren-dap --test dap_e2e disconnect_in_attach_detaches_and_runs_to_completion` → PASS
Run: `cargo test -p wren-dap` → ALL PASS (full crate — every migrated `run` caller compiles + passes)
Run: `cargo test -p wren-core --features debug` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): attach request + ServerMode + detach-on-disconnect"
```

---

## Task 3: TCP transport (`serve_tcp`) + TCP attach e2e

**Files:**
- Modify: `crates/wren-dap/src/session.rs` (or `server.rs`) — `serve_tcp`
- Modify: `crates/wren-dap/src/lib.rs` (export if needed)
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `server::run` + `ServerMode::Attach` (Task 2).
- Produces: `pub fn serve_tcp(addr: std::net::SocketAddr, program: String) -> std::io::Result<std::net::SocketAddr>` — binds, returns the bound addr, accepts one client, runs the attach server, returns when the session ends.

- [ ] **Step 1: Write the failing TCP e2e**

```rust
#[test]
fn attach_over_tcp() {
    use std::io::{BufReader, Write};
    use std::net::TcpStream;
    let prog = fixture("attach_prog.wren");
    // Bind on an ephemeral port on a background thread; hand the bound addr back.
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let prog_for_server = prog.clone();
    let server = std::thread::spawn(move || {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        addr_tx.send(addr).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        wren_dap::server::run(reader, stream, wren_dap::server::ServerMode::Attach { program: prog_for_server });
    });
    let addr = addr_rx.recv().unwrap();
    let mut client = TcpStream::connect(addr).unwrap();
    let read_half = client.try_clone().unwrap();

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}))).unwrap();

    let mut reader = BufReader::new(read_half);
    let mut stopped = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" { break; }
    }
    assert!(stopped, "attach over TCP should stop at the breakpoint");
    server.join().unwrap();
}
```

(This test inlines the listen/accept to prove the transport works with `run`. `serve_tcp` packages exactly this.)

- [ ] **Step 2: Run to verify it passes (transport works with `run`)**

Run: `cargo test -p wren-dap --test dap_e2e attach_over_tcp`
Expected: PASS — `run` already accepts a `TcpStream` (it is `Write + Send + 'static`) and a `BufReader<TcpStream>`.

- [ ] **Step 3: Add `serve_tcp`**

In `crates/wren-dap/src/server.rs`:

```rust
/// Host a one-shot attach DAP server: bind `addr`, accept one client, and run
/// the attach-mode server for `program` over the socket. Returns the bound
/// address (useful when `addr` has port 0). Blocks until the session ends.
pub fn serve_tcp(addr: std::net::SocketAddr, program: String) -> std::io::Result<std::net::SocketAddr> {
    let listener = std::net::TcpListener::bind(addr)?;
    let bound = listener.local_addr()?;
    log::info!("wren-dap: attach server listening on {bound}");
    let (stream, _peer) = listener.accept()?;
    let reader = std::io::BufReader::new(stream.try_clone()?);
    run(reader, stream, ServerMode::Attach { program });
    Ok(bound)
}
```

(`run` returns `()` when the session ends; `serve_tcp` then returns `Ok(bound)`. The bound addr is also logged before accept so a caller could read it from logs.)

- [ ] **Step 4: Run the suites**

Run: `cargo test -p wren-dap --test dap_e2e attach_over_tcp` → PASS
Run: `cargo test -p wren-dap` → all PASS
Run: `cargo build -p wren-dap` → clean (serve_tcp compiles)
Run: `cargo test --workspace` (feature off) → 0 failures
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): serve_tcp transport for attach"
```

---

## Task 4: CLI `--inspect` mode + docs

**Files:**
- Modify: `crates/wren-cli/src/main.rs`, `crates/wren-cli/Cargo.toml`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`
- Test: `crates/wren-cli/tests/inspect.rs` (new, light)

**Interfaces:**
- Consumes: `wren_dap::server::serve_tcp` (Task 3).

- [ ] **Step 1: Add the optional dependency + feature**

First, `wren-dap` is NOT yet in `[workspace.dependencies]` — add it to the root `Cargo.toml`:

```toml
[workspace.dependencies]
wren-syntax  = { path = "crates/wren-syntax",  version = "0.4.0" }
wren-core    = { path = "crates/wren-core",    version = "0.4.0" }
wren-macros  = { path = "crates/wren-macros",  version = "0.4.0" }
wren-analyzer = { path = "crates/wren-analyzer", version = "0.4.0" }
wren-dap     = { path = "crates/wren-dap",     version = "0.4.0" }
```

Then in `crates/wren-cli/Cargo.toml`, add the optional dep + features (the file currently has an empty `[features]` section — fill it):

```toml
[dependencies]
wren-core   = { workspace = true }
wren-syntax = { workspace = true }
wren-dap    = { workspace = true, optional = true }
ariadne = "0.6"
env_logger = "0.11"
rustyline = "14"

[features]
default = ["inspect"]
inspect = ["dep:wren-dap"]
```

(`wren-dap` enables `wren-core`'s `debug` feature transitively; with the `inspect` feature off — `--no-default-features` — the CLI builds without it.)

- [ ] **Step 2: Write the failing test**

Create `crates/wren-cli/tests/inspect.rs`:

```rust
// The inspect server binds a TCP port and waits for a client; this test only
// verifies the flag parser selects an inspect port (the full editor flow is
// covered by wren-dap's attach_over_tcp e2e).
#[test]
fn inspect_flag_parses_port() {
    assert_eq!(wren_cli::parse_inspect(&["wren".into(), "--inspect=5005".into(), "x.wren".into()]), Some(5005));
    assert_eq!(wren_cli::parse_inspect(&["wren".into(), "--inspect".into(), "x.wren".into()]), Some(4711));
    assert_eq!(wren_cli::parse_inspect(&["wren".into(), "x.wren".into()]), None);
}
```

`wren-cli` is currently bin-only, so this test won't link. Add a `[lib]` to `crates/wren-cli/Cargo.toml` and a `crates/wren-cli/src/lib.rs` that exposes `pub fn parse_inspect(...)` (and any shared helpers), then have `main.rs` use it (`use wren_cli::parse_inspect;`). Keep `parse_inspect` pure/total. Cargo manifest additions:

```toml
[lib]
name = "wren_cli"
path = "src/lib.rs"
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p wren-cli --test inspect`
Expected: FAIL — `parse_inspect` undefined.

- [ ] **Step 4: Implement `parse_inspect` + wire `--inspect` in `main`**

Add `parse_inspect` (in `wren-cli`'s lib or main, exported for the test):

```rust
/// Parse an `--inspect` / `--inspect=PORT` flag from argv. Returns the port to
/// listen on (default 4711) when present, else None.
pub fn parse_inspect(args: &[String]) -> Option<u16> {
    for a in args.iter().skip(1) {
        if a == "--inspect" {
            return Some(4711);
        }
        if let Some(rest) = a.strip_prefix("--inspect=") {
            return rest.parse().ok().or(Some(4711));
        }
    }
    None
}
```

In `crates/wren-cli/src/main.rs`, before the normal run path, branch on inspect mode (gated on the `inspect` feature):

```rust
    #[cfg(feature = "inspect")]
    if let Some(port) = parse_inspect(&args) {
        // The script path is the first non-flag argument.
        let script = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();
        match script {
            Some(path) => {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                println!("wren: waiting for debugger on {addr}");
                if let Err(e) = wren_dap::server::serve_tcp(addr, path) {
                    eprintln!("wren: inspect server error: {e}");
                    process::exit(70);
                }
                return;
            }
            None => {
                eprintln!("wren: --inspect requires a script path");
                process::exit(64);
            }
        }
    }
```

(Place this after `args` is collected and before the `args[1]` script-read path. The non-inspect path is unchanged.)

- [ ] **Step 5: Run the tests + suites**

Run: `cargo test -p wren-cli --test inspect` → PASS
Run: `cargo test -p wren-cli` → all PASS
Run: `cargo test --workspace` → 0 failures
Run: `cargo build -p wren-cli --no-default-features` → clean (inspect compiled out; `--inspect` simply isn't handled)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 6: Docs**

Update `crates/wren-dap/README.md` and `editors/vscode/README.md`: the debugger can run as a **TCP attach server** — `wren --inspect[=PORT] script.wren` hosts a DAP server (default port 4711) and waits for an editor to attach; configure the editor with a DAP `attach` request to `127.0.0.1:PORT`. On disconnect the program detaches and runs to completion. Note the limitations: localhost only, no auth/TLS, one client at a time, and the server waits for the client before running the script.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-cli README* crates/wren-dap/README.md editors/vscode/README.md
git commit -m "feat(cli): --inspect TCP debug-server mode + docs"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — TCP transport* → `serve_tcp` (Task 3); the TCP e2e proves `run` works over a socket.
- *Component 1 — ServerMode + attach request* → Task 2 (`ServerMode`, `run` signature, the `attach` arm).
- *Component 2 — detach-on-disconnect* → `Detach` handle + hook check (Task 1); `DriverCommand::Detach` + attach disconnect arm (Task 2).
- *Component 3 — CLI --inspect* → Task 4 (flag parse + `serve_tcp` + feature gate).
- *No C patch / feature-off byte-identical* → only the `Detach` atomic + hook check (debug-gated); every task runs the feature-off `wren-core` build.
- *Backward-compat (stdio launch unchanged)* → `main.rs` passes `ServerMode::Launch`; all existing e2e migrated to `Launch`.
- *Testing (attach e2e, disconnect-detaches, TCP, CLI, regression)* → Tasks 1–4.

**Placeholder scan:** No TBD/TODO. Task 2 Step 5 and Task 4 Step 1 use "…" / "merge existing" only for *preservation* (keep the existing driver arms / existing Cargo features); the changed lines are shown in full. Task 3 Step 1's test inlines listen/accept to validate the transport before `serve_tcp` packages it — a deliberate ordering, not a gap.

**Type consistency:** `Detach { new(), request(&self), pub(crate) taken(&self)->bool, Clone, Default }`; `new_with_handles(breakpoints, pause, exc_filters, detach)`; `ServerMode::{Launch, Attach{program: String}}`; `run(reader, writer, mode)`; `DriverCommand::Detach`; `spawn_driver(.., Detach)` / `launch(.., &Detach, &str)`; `serve_tcp(SocketAddr, String) -> io::Result<SocketAddr>`; `parse_inspect(&[String]) -> Option<u16>` are consistent across tasks. The `attach` arm reuses `DriverCommand::Launch { program }` with the preset program (no new run path in the driver beyond `Detach`).

**Ordering:** Task 1 adds the `Detach` mechanism (hook honors it; nothing sets it yet — behavior-preserving). Task 2 adds `ServerMode`/`attach`/the shared `Detach` wiring + disconnect-detaches (the attach server, testable over the in-memory pipe). Task 3 adds the real TCP transport + a TCP e2e. Task 4 adds the CLI `--inspect` host + docs. Each task ends green and independently reviewable.
