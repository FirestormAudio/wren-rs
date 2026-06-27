# VM Debugger — Phase 3 Implementation Plan (`wren-dap`)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `wren-dap` binary speaking the Debug Adapter Protocol over stdio: launch a `.wren` file, set line breakpoints, hit them, inspect stack + variables, step, continue, and stream output — proven by a scripted in-process DAP test.

**Architecture:** A new `crates/wren-dap` crate depends on `wren-core` (feature `debug`) + `serde`/`serde_json`. Three threads: a **reader** (parses DAP from stdin, answers stateless requests, forwards the rest), a **driver** (owns the `DebugSession`; a command loop where launch/continue/step run until the next stop via `wait_stopped()`, emitting `stopped`/`terminated`), and a **VM thread** (runs `interpret`, routing output to DAP events). Breakpoints live in a shared `Breakpoints` handle the reader updates and the hook reads.

**Tech Stack:** Rust, `serde`/`serde_json`, `std::thread`, `std::sync::mpsc`, `Arc<Mutex>`, FFI (via `wren-core`).

## Global Constraints

- New crate `crates/wren-dap` (added to workspace `members`); deps `wren-core { features = ["debug"] }`, `serde { features = ["derive"] }`, `serde_json`. Only `wren-core` stays std-only; this crate may use these deps.
- Synchronous, thread-based I/O (no async runtime).
- Hand-rolled DAP types — model only the subset used here.
- The one `wren-core` change (the `Breakpoints` handle) is behind the existing `debug` feature and keeps `DebugSession::new(HashSet<i32>)` working unchanged.
- DAP framing is `Content-Length: N\r\n\r\n<json-utf8>`.
- All outgoing messages go through one shared `Mutex`-guarded writer so frames never interleave; a shared `AtomicI64` supplies the outgoing `seq`.

---

## File Structure

- `crates/wren-core/src/vm/debug.rs` — add `Breakpoints`; switch `DebugHook` to it; add `new_with_breakpoints`.
- `crates/wren-core/src/vm/mod.rs` — re-export `Breakpoints` (gated).
- `crates/wren-dap/Cargo.toml`, `src/lib.rs`, `src/main.rs` — crate + entry.
- `crates/wren-dap/src/codec.rs` — Content-Length framing.
- `crates/wren-dap/src/protocol.rs` — DAP message helpers (build responses/events; parse requests) + `seq`.
- `crates/wren-dap/src/session.rs` — driver + VM thread orchestration.
- `crates/wren-dap/src/server.rs` — reader loop + `run(reader, writer)`.
- `crates/wren-dap/tests/dap_e2e.rs` — scripted end-to-end test + in-memory pipe harness.
- `crates/wren-dap/tests/fixtures/*.wren` — test programs.

---

## Task 1: `Breakpoints` shared handle (wren-core)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-core/src/vm/mod.rs` (re-export)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct Breakpoints` (`Clone`) with `Breakpoints::new(HashSet<i32>) -> Self`, `set(&self, HashSet<i32>)`, `pub(crate) fn contains(&self, line: i32) -> bool`; `DebugSession::new_with_breakpoints(Breakpoints) -> (DebugSession, DebugHook)`. `DebugSession::new(HashSet<i32>)` unchanged (now wraps a `Breakpoints`).

- [ ] **Step 1: Write the failing test**

Add to the `tests` module in `debug.rs`:

```rust
    #[test]
    fn dynamic_breakpoint_added_after_session_creation_is_honored() {
        use super::Breakpoints;
        use crate::vm::CWrenVm;
        use std::collections::HashSet;

        // Start with NO breakpoints; add line 2 via the shared handle before running.
        let bps = Breakpoints::new(HashSet::new());
        let (session, hook) = DebugSession::new_with_breakpoints(bps.clone());
        bps.set(HashSet::from([2]));

        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(2), "shared handle update must be seen by the hook");
        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::dynamic_breakpoint_added_after_session_creation_is_honored`
Expected: FAIL to compile — `Breakpoints` / `new_with_breakpoints` missing.

- [ ] **Step 3: Add the `Breakpoints` type**

In `debug.rs` (top, near the other types — ensure `use std::sync::{Arc, Mutex};` is present):

```rust
/// A shared, mutable set of breakpoint lines. Cloneable: the hook holds one
/// clone (read each line) and a controller (e.g. the DAP reader thread) holds
/// another to update breakpoints at any time.
#[derive(Clone)]
pub struct Breakpoints(Arc<Mutex<HashSet<i32>>>);

impl Breakpoints {
    /// Create a handle seeded with the given lines.
    pub fn new(lines: HashSet<i32>) -> Self {
        Breakpoints(Arc::new(Mutex::new(lines)))
    }

    /// Replace the breakpoint set.
    pub fn set(&self, lines: HashSet<i32>) {
        *self.0.lock().unwrap() = lines;
    }

    /// Whether `line` is a breakpoint. Called by the hook on each line.
    pub(crate) fn contains(&self, line: i32) -> bool {
        self.0.lock().unwrap().contains(&line)
    }
}
```

- [ ] **Step 4: Switch `DebugHook` to `Breakpoints` and add the constructor**

Change the `DebugHook` field:

```rust
    breakpoints: Breakpoints,
```

Replace `DebugSession::new` and add `new_with_breakpoints` (share one builder):

```rust
    /// Create a controller + hook pair that breaks on the given source lines.
    pub fn new(breakpoints: HashSet<i32>) -> (DebugSession, DebugHook) {
        Self::new_with_breakpoints(Breakpoints::new(breakpoints))
    }

    /// Create a controller + hook pair sharing an existing `Breakpoints` handle,
    /// so breakpoints can be updated at runtime through that handle.
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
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
            },
        )
    }
```

Update the `bp_hit` line in the trampoline:

```rust
        let bp_hit = hook.breakpoints.contains(line);
```

- [ ] **Step 5: Re-export `Breakpoints`**

In `crates/wren-core/src/vm/mod.rs`, extend the gated re-export:

```rust
#[cfg(feature = "debug")]
pub use self::debug::{Breakpoints, DebugSession, FrameInfo, LocalVar};
```

- [ ] **Step 6: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug debug::tests::dynamic_breakpoint_added_after_session_creation_is_honored`
Expected: PASS.

- [ ] **Step 7: No regression**

Run: `cargo test -p wren-core --features debug debug::` (existing Phase 1/2 debug tests still pass — `new(HashSet)` unchanged)
Run: `cargo build -p wren-core` (feature off, clean)
Expected: all PASS / clean.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-core/src/vm/mod.rs
git commit -m "feat(debug): shared Breakpoints handle for runtime updates"
```

---

## Task 2: Crate skeleton + message codec

**Files:**
- Create: `crates/wren-dap/Cargo.toml`, `src/lib.rs`, `src/main.rs`, `src/codec.rs`
- Modify: `Cargo.toml` (workspace `members`)
- Test: `crates/wren-dap/src/codec.rs` tests

**Interfaces:**
- Produces: `wren_dap::codec::read_message(&mut impl BufRead) -> io::Result<Option<serde_json::Value>>` (Ok(None) on clean EOF); `wren_dap::codec::write_message(&mut impl Write, &serde_json::Value) -> io::Result<()>`.

- [ ] **Step 1: Create the crate and register it**

`crates/wren-dap/Cargo.toml`:

```toml
[package]
name = "wren-dap"
version.workspace = true
authors.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true
repository.workspace = true
description = "Debug Adapter Protocol server for Wren"

[[bin]]
name = "wren-dap"
path = "src/main.rs"

[lib]
name = "wren_dap"
path = "src/lib.rs"

[dependencies]
wren-core = { workspace = true, features = ["debug"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[lints]
workspace = true
```

In the root `Cargo.toml`, add `"crates/wren-dap",` to `members`. (Confirm `wren-core` is referenced as `wren-core = { workspace = true }` in `[workspace.dependencies]`; if the workspace doesn't define it there, use `wren-core = { path = "../wren-core", features = ["debug"] }`.)

`crates/wren-dap/src/lib.rs`:

```rust
//! Debug Adapter Protocol server for Wren.
pub mod codec;
```

`crates/wren-dap/src/main.rs`:

```rust
fn main() {
    // Real entry wired up in a later task.
    eprintln!("wren-dap: not yet wired to stdio");
}
```

- [ ] **Step 2: Write the failing codec test**

`crates/wren-dap/src/codec.rs` (test module at the bottom):

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_a_message() {
        let msg = serde_json::json!({"seq": 1, "type": "request", "command": "initialize"});
        let mut buf: Vec<u8> = Vec::new();
        write_message(&mut buf, &msg).unwrap();
        // Framed as Content-Length.
        let text = String::from_utf8(buf.clone()).unwrap();
        assert!(text.starts_with("Content-Length: "));
        assert!(text.contains("\r\n\r\n"));

        let mut reader = std::io::BufReader::new(Cursor::new(buf));
        let got = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(got, msg);
    }

    #[test]
    fn returns_none_on_clean_eof() {
        let mut reader = std::io::BufReader::new(Cursor::new(Vec::new()));
        assert!(read_message(&mut reader).unwrap().is_none());
    }
}
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p wren-dap codec`
Expected: FAIL to compile — `read_message`/`write_message` missing.

- [ ] **Step 4: Implement the codec**

Top of `crates/wren-dap/src/codec.rs`:

```rust
//! DAP message framing: `Content-Length: N\r\n\r\n<json>`.

use std::io::{self, BufRead, Read, Write};

/// Read one framed message. Returns `Ok(None)` on a clean EOF before any header.
pub fn read_message(reader: &mut impl BufRead) -> io::Result<Option<serde_json::Value>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            // EOF. Clean only if we hadn't started a header.
            return if content_length.is_none() {
                Ok(None)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF mid-header"))
            };
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break; // end of headers
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            content_length = Some(value.trim().parse().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length")
            })?);
        }
        // Other headers are ignored.
    }
    let len = content_length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(value))
}

/// Write one framed message.
pub fn write_message(writer: &mut impl Write, message: &serde_json::Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}
```

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p wren-dap codec`
Expected: both PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap Cargo.toml
git commit -m "feat(dap): wren-dap crate skeleton + Content-Length codec"
```

---

## Task 3: DAP protocol helpers

**Files:**
- Create: `crates/wren-dap/src/protocol.rs`
- Modify: `crates/wren-dap/src/lib.rs` (add `pub mod protocol;`)
- Test: `crates/wren-dap/src/protocol.rs` tests

**Interfaces:**
- Produces: `Seq` (`Seq::new() -> Seq`, `next(&self) -> i64`); `response(request: &Value, body: Value) -> Value`; `error_response(request: &Value, message: &str) -> Value`; `event(seq: &Seq, event: &str, body: Value) -> Value`; helpers `req_command(&Value) -> &str`, `req_seq(&Value) -> i64`, `req_arguments(&Value) -> &Value`.

- [ ] **Step 1: Write the failing test**

`crates/wren-dap/src/protocol.rs` test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_success_response_echoing_command_and_seq() {
        let request = serde_json::json!({"seq": 7, "type": "request", "command": "threads"});
        let seq = Seq::new();
        let resp = response_with_seq(&seq, &request, serde_json::json!({"threads": []}));
        assert_eq!(resp["type"], "response");
        assert_eq!(resp["request_seq"], 7);
        assert_eq!(resp["command"], "threads");
        assert_eq!(resp["success"], true);
        assert_eq!(resp["body"]["threads"], serde_json::json!([]));
        assert!(resp["seq"].as_i64().unwrap() >= 1);
    }

    #[test]
    fn builds_event_with_increasing_seq() {
        let seq = Seq::new();
        let e1 = event(&seq, "initialized", serde_json::Value::Null);
        let e2 = event(&seq, "terminated", serde_json::json!({}));
        assert_eq!(e1["type"], "event");
        assert_eq!(e1["event"], "initialized");
        assert!(e2["seq"].as_i64().unwrap() > e1["seq"].as_i64().unwrap());
    }

    #[test]
    fn reads_request_fields() {
        let request = serde_json::json!({"seq": 3, "type": "request", "command": "launch",
            "arguments": {"program": "x.wren"}});
        assert_eq!(req_command(&request), "launch");
        assert_eq!(req_seq(&request), 3);
        assert_eq!(req_arguments(&request)["program"], "x.wren");
    }
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap protocol`
Expected: FAIL to compile.

- [ ] **Step 3: Implement the helpers**

`crates/wren-dap/src/protocol.rs`:

```rust
//! DAP message construction + accessors. Only the subset wren-dap uses.

use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{json, Value};

/// Monotonic source of outgoing message `seq` numbers.
pub struct Seq(AtomicI64);

impl Seq {
    pub fn new() -> Self {
        Seq(AtomicI64::new(1))
    }
    /// Next `seq` (1, 2, 3, ...).
    pub fn next(&self) -> i64 {
        self.0.fetch_add(1, Ordering::SeqCst)
    }
}

impl Default for Seq {
    fn default() -> Self {
        Self::new()
    }
}

/// A success response to `request` with `body`, stamped with the next `seq`.
pub fn response_with_seq(seq: &Seq, request: &Value, body: Value) -> Value {
    json!({
        "seq": seq.next(),
        "type": "response",
        "request_seq": req_seq(request),
        "command": req_command(request),
        "success": true,
        "body": body,
    })
}

/// A failure response to `request`.
pub fn error_response(seq: &Seq, request: &Value, message: &str) -> Value {
    json!({
        "seq": seq.next(),
        "type": "response",
        "request_seq": req_seq(request),
        "command": req_command(request),
        "success": false,
        "message": message,
    })
}

/// An event with `body`, stamped with the next `seq`.
pub fn event(seq: &Seq, event: &str, body: Value) -> Value {
    json!({
        "seq": seq.next(),
        "type": "event",
        "event": event,
        "body": body,
    })
}

pub fn req_command(request: &Value) -> &str {
    request["command"].as_str().unwrap_or("")
}

pub fn req_seq(request: &Value) -> i64 {
    request["seq"].as_i64().unwrap_or(0)
}

pub fn req_arguments(request: &Value) -> &Value {
    &request["arguments"]
}
```

Add `pub mod protocol;` to `crates/wren-dap/src/lib.rs`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wren-dap protocol`
Expected: all PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-dap/src/protocol.rs crates/wren-dap/src/lib.rs
git commit -m "feat(dap): DAP message helpers + seq counter"
```

---

## Task 4: Server reader loop + initialize/threads/disconnect + e2e harness

**Files:**
- Create: `crates/wren-dap/src/server.rs`, `crates/wren-dap/src/session.rs` (stub)
- Modify: `crates/wren-dap/src/lib.rs`, `src/main.rs`
- Test: `crates/wren-dap/tests/dap_e2e.rs` (+ in-memory pipe harness)

**Interfaces:**
- Produces: `wren_dap::server::run(reader: impl BufRead, writer: impl Write + Send + 'static)` — runs the message loop until `disconnect`/EOF. A shared `Writer` type (`Arc<Mutex<Box<dyn Write + Send>>>`) and `fn write(&Writer, &Seq, Value)` used to emit messages.

- [ ] **Step 1: Write the failing e2e test (with the pipe harness)**

`crates/wren-dap/tests/dap_e2e.rs`:

```rust
use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

/// A blocking in-memory pipe: `Read` blocks until bytes or close; `Write` appends.
#[derive(Clone)]
struct Pipe {
    inner: Arc<(Mutex<(VecDeque<u8>, bool)>, Condvar)>, // (buffer, closed)
}

impl Pipe {
    fn new() -> Self {
        Pipe { inner: Arc::new((Mutex::new((VecDeque::new(), false)), Condvar::new())) }
    }
    fn close(&self) {
        let mut g = self.inner.0.lock().unwrap();
        g.1 = true;
        self.inner.1.notify_all();
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = self.inner.0.lock().unwrap();
        g.0.extend(buf.iter().copied());
        self.inner.1.notify_all();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut g = self.inner.0.lock().unwrap();
        loop {
            if !g.0.is_empty() {
                let n = g.0.len().min(buf.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = g.0.pop_front().unwrap();
                }
                return Ok(n);
            }
            if g.1 {
                return Ok(0); // EOF
            }
            g = self.inner.1.wait(g).unwrap();
        }
    }
}

fn frame(msg: serde_json::Value) -> Vec<u8> {
    let body = serde_json::to_vec(&msg).unwrap();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

/// Read framed messages from `pipe` until `count` are collected.
fn read_n(pipe: &Pipe, count: usize) -> Vec<serde_json::Value> {
    let mut reader = BufReader::new(pipe.clone());
    let mut out = Vec::new();
    while out.len() < count {
        match wren_dap::codec::read_message(&mut reader).unwrap() {
            Some(v) => out.push(v),
            None => break,
        }
    }
    out
}

#[test]
fn initialize_threads_disconnect() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();

    let server_in = to_server.clone();
    let server_out = from_server.clone();
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(server_in), server_out);
    });

    let mut client = to_server.clone();
    client.write_all(&frame(serde_json::json!({
        "seq": 1, "type": "request", "command": "initialize",
        "arguments": {"adapterID": "wren"}
    }))).unwrap();

    // initialize → response (success) + an `initialized` event (order: response then event).
    let msgs = read_n(&from_server, 2);
    let resp = msgs.iter().find(|m| m["type"] == "response" && m["command"] == "initialize").unwrap();
    assert_eq!(resp["success"], true);
    assert_eq!(resp["body"]["supportsConfigurationDoneRequest"], true);
    assert!(msgs.iter().any(|m| m["type"] == "event" && m["event"] == "initialized"));

    client.write_all(&frame(serde_json::json!({
        "seq": 2, "type": "request", "command": "threads"
    }))).unwrap();
    let msgs = read_n(&from_server, 1);
    let threads = &msgs[0]["body"]["threads"];
    assert_eq!(threads[0]["id"], 1);
    assert_eq!(threads[0]["name"], "main");

    client.write_all(&frame(serde_json::json!({
        "seq": 3, "type": "request", "command": "disconnect"
    }))).unwrap();
    let _ = read_n(&from_server, 1);
    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e initialize_threads_disconnect`
Expected: FAIL to compile — `server::run` missing.

- [ ] **Step 3: Add the session stub**

`crates/wren-dap/src/session.rs`:

```rust
//! Driver + VM-thread orchestration. Filled in by later tasks.

use crate::server::Writer;
use wren_core::vm::Breakpoints;

/// Commands the reader thread forwards to the driver. Extended in later tasks.
pub enum DriverCommand {
    Disconnect,
}

/// Spawn the driver thread. Returns a sender for [`DriverCommand`]s.
/// (Launch/stack/step handling is added in later tasks.)
pub fn spawn_driver(
    _writer: Writer,
    _seq: std::sync::Arc<crate::protocol::Seq>,
    _breakpoints: Breakpoints,
) -> std::sync::mpsc::Sender<DriverCommand> {
    let (tx, rx) = std::sync::mpsc::channel::<DriverCommand>();
    std::thread::spawn(move || {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                DriverCommand::Disconnect => break,
            }
        }
    });
    tx
}
```

- [ ] **Step 4: Implement the server reader loop**

`crates/wren-dap/src/server.rs`:

```rust
//! DAP server: reads requests, answers stateless ones, forwards the rest.

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use wren_core::vm::Breakpoints;

use crate::protocol::{event, req_command, response_with_seq, Seq};
use crate::session::{spawn_driver, DriverCommand};

/// Shared, frame-serializing writer for all outgoing messages.
pub type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// Emit one framed message through the shared writer.
pub fn write(writer: &Writer, message: &Value) {
    let mut w = writer.lock().unwrap();
    let _ = crate::codec::write_message(&mut *w, message);
}

/// Run the DAP message loop until `disconnect` or EOF.
pub fn run(mut reader: impl BufRead, writer: impl Write + Send + 'static) {
    let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
    let seq = Arc::new(Seq::new());
    let breakpoints = Breakpoints::new(HashSet::new());
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone());

    loop {
        let message = match crate::codec::read_message(&mut reader) {
            Ok(Some(m)) => m,
            Ok(None) => break,           // EOF
            Err(e) => {
                eprintln!("wren-dap: read error: {e}");
                break;
            }
        };
        if message["type"] != "request" {
            continue;
        }
        match req_command(&message) {
            "initialize" => {
                write(&writer, &response_with_seq(&seq, &message, json!({
                    "supportsConfigurationDoneRequest": true
                })));
                write(&writer, &event(&seq, "initialized", Value::Null));
            }
            "threads" => {
                write(&writer, &response_with_seq(&seq, &message, json!({
                    "threads": [{"id": 1, "name": "main"}]
                })));
            }
            "disconnect" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                let _ = driver.send(DriverCommand::Disconnect);
                break;
            }
            other => {
                // Unhandled commands get a benign empty success for now; later
                // tasks route launch/breakpoints/stack/step here.
                eprintln!("wren-dap: unhandled command '{other}'");
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
        }
    }
}
```

Add to `crates/wren-dap/src/lib.rs`:

```rust
pub mod protocol;
pub mod codec;
pub mod server;
pub mod session;
```

Wire `crates/wren-dap/src/main.rs`:

```rust
use std::io::{stdin, stdout, BufReader};

fn main() {
    let reader = BufReader::new(stdin().lock());
    wren_dap::server::run(reader, stdout());
}
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-dap --test dap_e2e initialize_threads_disconnect`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): server loop with initialize/threads/disconnect + e2e harness"
```

---

## Task 5: launch + VM thread + output + terminated

**Files:**
- Modify: `crates/wren-dap/src/session.rs`, `src/server.rs`
- Create: `crates/wren-dap/tests/fixtures/hello.wren`
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `server::Writer`, `write`, `Seq`, `Breakpoints` (Task 1), `CWrenVm` (`new(write_fn)`, `attach_debugger`, `interpret`, `detach_debugger`).
- Produces: `DriverCommand::Launch { program: String }`; the driver runs the program on a VM thread, emits `output` events for program text, and `terminated` + `exited` on completion. Adds `run_until_stop` internal used by later tasks.

- [ ] **Step 1: Create the fixture**

`crates/wren-dap/tests/fixtures/hello.wren`:

```wren
System.print("hello from wren")
```

- [ ] **Step 2: Write the failing test**

Add to `dap_e2e.rs`:

```rust
fn fixture(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn launch_runs_program_and_emits_output_then_terminated() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));

    let mut client = to_server.clone();
    for (seq, msg) in [
        serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}),
        serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program": fixture("hello.wren")}}),
    ] {
        let _ = seq;
        client.write_all(&frame(msg)).unwrap();
    }

    // Collect until we see `terminated`.
    let mut reader = BufReader::new(from_server.clone());
    let mut saw_output = false;
    let mut saw_terminated = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["type"] == "event" && m["event"] == "output" {
            if m["body"]["output"].as_str().unwrap_or("").contains("hello from wren") {
                saw_output = true;
            }
        }
        if m["type"] == "event" && m["event"] == "terminated" {
            saw_terminated = true;
            break;
        }
    }
    assert!(saw_output, "expected program output event");
    assert!(saw_terminated, "expected terminated event");

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e launch_runs_program_and_emits_output_then_terminated`
Expected: FAIL — `launch` currently returns an empty success and never runs anything.

- [ ] **Step 4: Implement launch in the driver**

Rewrite `crates/wren-dap/src/session.rs`:

```rust
//! Driver + VM-thread orchestration.

use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use serde_json::{json, Value};
use wren_core::vm::{Breakpoints, CWrenVm, DebugSession};

use crate::protocol::{event, Seq};
use crate::server::{write, Writer};

/// Commands the reader thread forwards to the driver.
pub enum DriverCommand {
    Launch { program: String },
    Disconnect,
}

/// Spawn the driver thread. Owns the `DebugSession` once a program is launched.
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints) -> Sender<DriverCommand> {
    let (tx, rx) = channel::<DriverCommand>();
    std::thread::spawn(move || {
        let mut session: Option<DebugSession> = None;
        while let Ok(cmd) = rx.recv() {
            match cmd {
                DriverCommand::Launch { program } => {
                    let s = launch(&writer, &seq, &breakpoints, &program);
                    session = Some(s);
                    run_until_stop(&writer, &seq, session.as_ref().unwrap());
                }
                DriverCommand::Disconnect => break,
            }
        }
    });
    tx
}

/// Spawn the VM thread for `program` and return the controller session.
fn launch(writer: &Writer, seq: &Arc<Seq>, breakpoints: &Breakpoints, program: &str) -> DebugSession {
    let source = std::fs::read_to_string(program).unwrap_or_default();
    let module = std::path::Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "main".to_string());

    let (session, hook) = DebugSession::new_with_breakpoints(breakpoints.clone());

    let out_writer = writer.clone();
    let out_seq = seq.clone();
    std::thread::spawn(move || {
        let write_fn = move |text: &str| {
            write(&out_writer, &event(&out_seq, "output", json!({
                "category": "stdout",
                "output": text,
            })));
        };
        let mut vm = CWrenVm::new(write_fn);
        vm.attach_debugger(hook);
        let _ = vm.interpret(&module, &source);
        vm.detach_debugger();
    });

    session
}

/// Block until the next stop. Emits `stopped` (kept generic here; refined for
/// reason in a later task) or, on termination, `terminated` + `exited`.
fn run_until_stop(writer: &Writer, seq: &Arc<Seq>, session: &DebugSession) {
    match session.wait_stopped() {
        Some(line) => {
            write(writer, &event(seq, "stopped", json!({
                "reason": "breakpoint",
                "threadId": 1,
                "line": line,
                "allThreadsStopped": true,
            })));
        }
        None => {
            write(writer, &event(seq, "terminated", json!({})));
            write(writer, &event(seq, "exited", json!({"exitCode": 0})));
        }
    }
}

/// Read the `program` field from a `launch` request's arguments.
pub fn launch_program(request: &Value) -> Option<String> {
    request["arguments"]["program"].as_str().map(|s| s.to_string())
}
```

In `server.rs`, route `launch` and `configurationDone`:

```rust
            "configurationDone" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
            "launch" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if let Some(program) = crate::session::launch_program(&message) {
                    let _ = driver.send(DriverCommand::Launch { program });
                }
            }
```

(Place these arms before the catch-all `other =>` arm.)

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-dap --test dap_e2e launch_runs_program_and_emits_output_then_terminated`
Expected: PASS — output event with the printed text, then terminated.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): launch a program, stream output, terminate"
```

---

## Task 6: setBreakpoints + stopped(breakpoint) + continue

**Files:**
- Modify: `crates/wren-dap/src/server.rs`, `src/session.rs`
- Create: `crates/wren-dap/tests/fixtures/three_lines.wren`
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `Breakpoints::set` (Task 1), `DebugSession::resume`.
- Produces: `setBreakpoints` handling on the reader thread (updates the shared `Breakpoints`, replies with verified breakpoints); `DriverCommand::Continue { request_seq }` → reply + `resume()` + `run_until_stop`.

- [ ] **Step 1: Create the fixture**

`crates/wren-dap/tests/fixtures/three_lines.wren`:

```wren
var a = 1
var b = 2
var c = 3
System.print(c)
```

- [ ] **Step 2: Write the failing test**

Add to `dap_e2e.rs`:

```rust
#[test]
fn breakpoint_stops_then_continue_finishes() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let prog = fixture("three_lines.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    // Expect a setBreakpoints response with verified=true for line 2, then a stopped(breakpoint) at line 2.
    let mut verified_line2 = false;
    let mut stopped_line2 = false;
    let mut terminated = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["command"] == "setBreakpoints" && m["type"] == "response" {
            let bps = &m["body"]["breakpoints"];
            verified_line2 = bps[0]["verified"] == true && bps[0]["line"] == 2;
        }
        if m["event"] == "stopped" {
            stopped_line2 = m["body"]["line"] == 2 && m["body"]["reason"] == "breakpoint";
            // Continue.
            client.write_all(&frame(serde_json::json!({"seq":9,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }
    assert!(verified_line2, "breakpoint at line 2 should be verified");
    assert!(stopped_line2, "should stop at line 2");
    assert!(terminated, "should terminate after continue");

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e breakpoint_stops_then_continue_finishes`
Expected: FAIL — `setBreakpoints`/`continue` not handled.

- [ ] **Step 4: Handle setBreakpoints (reader) + continue (driver)**

In `server.rs`, the reader thread needs its own `Breakpoints` clone. Capture it where `breakpoints` is created (`run`) and add arms:

```rust
            "setBreakpoints" => {
                let args = &message["arguments"];
                let lines: Vec<i64> = args["breakpoints"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|b| b["line"].as_i64()).collect())
                    .unwrap_or_default();
                breakpoints.set(lines.iter().map(|l| *l as i32).collect());
                let verified: Vec<Value> = lines.iter()
                    .map(|l| json!({"verified": true, "line": l}))
                    .collect();
                write(&writer, &response_with_seq(&seq, &message, json!({"breakpoints": verified})));
            }
            "continue" => {
                let _ = driver.send(DriverCommand::Continue { request: message.clone() });
            }
```

(`breakpoints` is already in scope in `run`; it's `Breakpoints`, `Clone`, so `breakpoints.set(...)` works and the same handle was passed to `spawn_driver`. Import `HashSet` is already present.)

In `session.rs`, add the `Continue` command and handle it. Extend `DriverCommand`:

```rust
    Continue { request: Value },
```

Add to the driver loop (the `match cmd` in `spawn_driver`):

```rust
                DriverCommand::Continue { request } => {
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.resume();
                        run_until_stop(&writer, &seq, s);
                    }
                }
```

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-dap --test dap_e2e breakpoint_stops_then_continue_finishes`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): line breakpoints, stopped events, continue"
```

---

## Task 7: stackTrace + scopes + variables

**Files:**
- Modify: `crates/wren-dap/src/server.rs`, `src/session.rs`
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `DebugSession::stack_trace() -> Vec<FrameInfo>` (`FrameInfo { name, line }`), `DebugSession::locals(i32) -> Vec<LocalVar>` (`LocalVar { name, value }`).
- Produces: `DriverCommand::{StackTrace, Scopes, Variables}` (each `{ request: Value }`), serviced while paused. Mapping: frame `id` = display index; scope `variablesReference` = `frameIndex + 1`; `variables` decodes `reference - 1`.

- [ ] **Step 1: Write the failing test**

Add to `dap_e2e.rs` (reuse `three_lines.wren`; at a stop on line 4, local `a` = `1` is in scope):

```rust
#[test]
fn stack_scopes_variables_at_a_stop() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let prog = fixture("three_lines.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":4}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut var_ref: i64 = 0;
    let mut found_a = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"stackTrace","arguments":{"threadId":1}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let frames = m["body"]["stackFrames"].as_array().unwrap();
            assert!(!frames.is_empty());
            let frame_id = frames[0]["id"].as_i64().unwrap();
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"scopes","arguments":{"frameId":frame_id}}))).unwrap();
        }
        if m["command"] == "scopes" && m["type"] == "response" {
            var_ref = m["body"]["scopes"][0]["variablesReference"].as_i64().unwrap();
            assert!(var_ref > 0);
            client.write_all(&frame(serde_json::json!({"seq":12,"type":"request","command":"variables","arguments":{"variablesReference":var_ref}}))).unwrap();
        }
        if m["command"] == "variables" && m["type"] == "response" {
            let vars = m["body"]["variables"].as_array().unwrap();
            found_a = vars.iter().any(|v| v["name"] == "a" && v["value"] == "1");
            client.write_all(&frame(serde_json::json!({"seq":13,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert!(found_a, "local `a` = 1 should be reported");

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e stack_scopes_variables_at_a_stop`
Expected: FAIL — `stackTrace`/`scopes`/`variables` not handled.

- [ ] **Step 3: Route the three requests to the driver**

In `server.rs`, add arms forwarding to the driver:

```rust
            "stackTrace" => { let _ = driver.send(DriverCommand::StackTrace { request: message.clone() }); }
            "scopes" => { let _ = driver.send(DriverCommand::Scopes { request: message.clone() }); }
            "variables" => { let _ = driver.send(DriverCommand::Variables { request: message.clone() }); }
```

- [ ] **Step 4: Service them in the driver**

In `session.rs`, extend `DriverCommand`:

```rust
    StackTrace { request: Value },
    Scopes { request: Value },
    Variables { request: Value },
```

Add driver-loop arms (each runs while paused, replying from the live session):

```rust
                DriverCommand::StackTrace { request } => {
                    let frames = session.as_ref().map(|s| s.stack_trace()).unwrap_or_default();
                    let stack_frames: Vec<Value> = frames.iter().enumerate().map(|(i, f)| json!({
                        "id": i as i64,
                        "name": f.name,
                        "line": f.line,
                        "column": 0,
                    })).collect();
                    let total = stack_frames.len();
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({
                        "stackFrames": stack_frames,
                        "totalFrames": total,
                    })));
                }
                DriverCommand::Scopes { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0);
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({
                        "scopes": [{
                            "name": "Locals",
                            "variablesReference": frame_id + 1,
                            "expensive": false,
                        }],
                    })));
                }
                DriverCommand::Variables { request } => {
                    let reference = request["arguments"]["variablesReference"].as_i64().unwrap_or(0);
                    let frame_index = (reference - 1) as i32;
                    let locals = session.as_ref().map(|s| s.locals(frame_index)).unwrap_or_default();
                    let vars: Vec<Value> = locals.iter().map(|l| json!({
                        "name": l.name,
                        "value": l.value,
                        "variablesReference": 0,
                    })).collect();
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({
                        "variables": vars,
                    })));
                }
```

(Add `use wren_core::vm::{FrameInfo, LocalVar};` only if needed — the methods return them; field access suffices without importing the types by name.)

- [ ] **Step 5: Run the test to verify it passes**

Run: `cargo test -p wren-dap --test dap_e2e stack_scopes_variables_at_a_stop`
Expected: PASS — `a` = `1` reported.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): stackTrace, scopes, and variables"
```

---

## Task 8: stepping (next/stepIn/stepOut) + full scripted e2e + docs

**Files:**
- Modify: `crates/wren-dap/src/server.rs`, `src/session.rs`
- Create: `crates/wren-dap/tests/fixtures/step.wren`, `crates/wren-dap/README.md`
- Modify: `README.md` (root)
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Consumes: `DebugSession::{step_over, step_in, step_out}`.
- Produces: `DriverCommand::{Next, StepIn, StepOut}` (each `{ request: Value }`) → reply + matching step + `run_until_stop` with reason `"step"`.

- [ ] **Step 1: Create the fixture**

`crates/wren-dap/tests/fixtures/step.wren`:

```wren
var x = 1
var y = 2
var z = 3
System.print(z)
```

- [ ] **Step 2: Write the failing test**

Add to `dap_e2e.rs`:

```rust
#[test]
fn step_over_emits_step_stopped() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let prog = fixture("step.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":1}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut stops = 0;
    let mut saw_step_reason = false;
    let mut terminated = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stops += 1;
            if m["body"]["reason"] == "step" {
                saw_step_reason = true;
            }
            if stops == 1 {
                // First stop is the breakpoint at line 1; step over to line 2.
                client.write_all(&frame(serde_json::json!({"seq":20,"type":"request","command":"next","arguments":{"threadId":1}}))).unwrap();
            } else {
                assert_eq!(m["body"]["line"], 2, "step over should land on line 2");
                client.write_all(&frame(serde_json::json!({"seq":21,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
            }
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }
    assert!(saw_step_reason, "second stop should have reason=step");
    assert!(terminated);

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 3: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e step_over_emits_step_stopped`
Expected: FAIL — `next` unhandled; also `run_until_stop` always reports reason `breakpoint`.

- [ ] **Step 4: Add step commands and a stop reason**

In `server.rs`, add arms:

```rust
            "next" => { let _ = driver.send(DriverCommand::Next { request: message.clone() }); }
            "stepIn" => { let _ = driver.send(DriverCommand::StepIn { request: message.clone() }); }
            "stepOut" => { let _ = driver.send(DriverCommand::StepOut { request: message.clone() }); }
```

In `session.rs`, give `run_until_stop` a reason parameter and add the step commands. Change `run_until_stop`'s signature to take a `reason: &str` and use it in the `stopped` body; update existing callers (`Launch` uses `"breakpoint"`, `Continue` uses `"breakpoint"`, the step commands use `"step"`):

```rust
fn run_until_stop(writer: &Writer, seq: &Arc<Seq>, session: &DebugSession, reason: &str) {
    match session.wait_stopped() {
        Some(line) => {
            write(writer, &event(seq, "stopped", json!({
                "reason": reason,
                "threadId": 1,
                "line": line,
                "allThreadsStopped": true,
            })));
        }
        None => {
            write(writer, &event(seq, "terminated", json!({})));
            write(writer, &event(seq, "exited", json!({"exitCode": 0})));
        }
    }
}
```

Update the `Launch` arm call to `run_until_stop(&writer, &seq, session.as_ref().unwrap(), "breakpoint")` and the `Continue` arm to `run_until_stop(&writer, &seq, s, "breakpoint")`. Extend `DriverCommand`:

```rust
    Next { request: Value },
    StepIn { request: Value },
    StepOut { request: Value },
```

Add driver-loop arms:

```rust
                DriverCommand::Next { request } => {
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_over();
                        run_until_stop(&writer, &seq, s, "step");
                    }
                }
                DriverCommand::StepIn { request } => {
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_in();
                        run_until_stop(&writer, &seq, s, "step");
                    }
                }
                DriverCommand::StepOut { request } => {
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_out();
                        run_until_stop(&writer, &seq, s, "step");
                    }
                }
```

- [ ] **Step 5: Run the stepping test + full e2e suite**

Run: `cargo test -p wren-dap --test dap_e2e`
Expected: all e2e tests PASS (initialize/threads/disconnect, launch+output, breakpoint+continue, stack/scopes/variables, step).

- [ ] **Step 6: Docs**

Create `crates/wren-dap/README.md`:

```markdown
# wren-dap

A [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/)
server for the Wren scripting language, built on `wren-core`'s debug backend.

Launch a `.wren` file under a DAP client and set line breakpoints, inspect the
call stack and in-scope local variables, step over/into/out, continue, and view
program output. Communicates over stdio using DAP's `Content-Length` framing.

Status: experimental MVP. Single-file `launch` only (no `attach`, conditional
breakpoints, `evaluate`, or fibers-as-threads yet).
```

In the root `README.md`, add `wren-dap` to the crate overview table/list with a one-line description (mirroring how `wren-lsp` is listed).

- [ ] **Step 7: Full verification**

Run: `cargo test --workspace` (no regressions)
Run: `cargo build --workspace`
Expected: all PASS / clean.

- [ ] **Step 8: Commit**

```bash
git add crates/wren-dap README.md
git commit -m "feat(dap): stepping requests, full e2e test, docs"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — dynamic breakpoints* → Task 1 (`Breakpoints` handle, `new_with_breakpoints`).
- *Component 1 — crate skeleton + codec* → Task 2.
- *DAP message helpers (protocol)* → Task 3.
- *Component 2 — threading/orchestration (reader/driver/VM)* → Tasks 4 (reader + driver stub), 5 (driver launch + VM thread), refined across 6–8.
- *Component 3 — message surface* → initialize/threads/disconnect (4), configurationDone/launch (5), setBreakpoints/continue (6), stackTrace/scopes/variables (7), next/stepIn/stepOut (8); events initialized (4), output/terminated/exited (5), stopped (5/6), reason step (8).
- *Component 4 — data mapping* → threads (4), breakpoints verified (6), stackTrace frame ids (7), scopes varRef=frameId+1 (7), variables decode (7), output (5), stopped reason (8).
- *Error handling* → codec errors (2/4: read error breaks loop), missing-program guarded (5), unhandled-command benign reply (4).
- *Testing* → codec unit (2), protocol unit (3), scripted e2e built up across 4–8; regression `cargo test --workspace` (8).

**Placeholder scan:** No TBD/TODO. Each code step has complete code; the only "fill in later" is the deliberate Task 4 `session.rs` stub, fully replaced in Task 5. One instruction references "mirror how `wren-lsp` is listed" for the README table row — acceptable (cosmetic, pattern shown).

**Type consistency:** `Breakpoints` (`new`/`set`/`contains`/`Clone`), `DebugSession::new_with_breakpoints`, `Writer = Arc<Mutex<Box<dyn Write + Send>>>`, `write(&Writer, &Value)`, `Seq` (`new`/`next`), `response_with_seq`/`event`/`error_response`/`req_command`/`req_seq`/`req_arguments`, `DriverCommand` variants (`Launch{program}`, `Disconnect`, `Continue{request}`, `StackTrace/Scopes/Variables/Next/StepIn/StepOut{request}`), and `run_until_stop(writer, seq, session, reason)` are used consistently across tasks. `FrameInfo { name, line }` and `LocalVar { name, value }` match the Phase 1/2 definitions. Note: `run_until_stop` gains its `reason` parameter in Task 8; Tasks 5–7 call the no-reason form, and Task 8 Step 4 explicitly updates those callers — flagged so the signature change isn't missed.

**Ordering:** Task 1 (core handle) first; 2→3 build the protocol plumbing; 4 establishes the loop + e2e harness; 5–8 add capability, each extending the scripted test. Each task ends green and independently reviewable.
