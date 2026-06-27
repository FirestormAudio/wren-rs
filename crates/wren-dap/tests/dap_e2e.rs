use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

fn fixture(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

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

#[test]
fn launch_runs_program_and_emits_output_then_terminated() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));

    let mut client = to_server.clone();
    for msg in [
        serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}),
        serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program": fixture("hello.wren")}}),
    ] {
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
            let var_ref = m["body"]["scopes"][0]["variablesReference"].as_i64().unwrap();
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

#[test]
fn disconnect_while_paused_terminates_cleanly() {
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

    // Drain server messages until the VM parks at the breakpoint.
    let mut reader = BufReader::new(from_server.clone());
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            break; // VM is now parked at line 2 inside the hook's cmd_rx.recv() loop.
        }
    }

    // Disconnect while the VM is parked. The driver receives Disconnect, drops
    // DebugSession (and thus cmd_tx), causing the hook's cmd_rx.recv() to error
    // → Err(_) => break → VM resumes and runs to completion.
    client.write_all(&frame(serde_json::json!({"seq":5,"type":"request","command":"disconnect"}))).unwrap();
    // Close the input side so the server reader terminates on its next read
    // (the disconnect arm already breaks the loop, but close is defensive).
    to_server.close();

    // KEY assertion: must complete without hanging. A deadlock here means the
    // disconnect-while-paused unpark path is broken.
    server.join().unwrap();
}
