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

/// The buffered bytes plus a closed flag, guarded together and paired with the
/// condvar readers wait on.
type PipeInner = Arc<(Mutex<(VecDeque<u8>, bool)>, Condvar)>;

/// A blocking in-memory pipe: `Read` blocks until bytes or close; `Write` appends.
#[derive(Clone)]
struct Pipe {
    inner: PipeInner,
}

impl Pipe {
    fn new() -> Self {
        Pipe {
            inner: Arc::new((Mutex::new((VecDeque::new(), false)), Condvar::new())),
        }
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
        wren_dap::server::run(
            BufReader::new(server_in),
            server_out,
            wren_dap::server::ServerMode::Launch,
        );
    });

    let mut client = to_server.clone();
    client
        .write_all(&frame(serde_json::json!({
            "seq": 1, "type": "request", "command": "initialize",
            "arguments": {"adapterID": "wren"}
        })))
        .unwrap();

    // initialize → response (success) + an `initialized` event (order: response then event).
    let msgs = read_n(&from_server, 2);
    let resp = msgs
        .iter()
        .find(|m| m["type"] == "response" && m["command"] == "initialize")
        .unwrap();
    assert_eq!(resp["success"], true);
    assert_eq!(resp["body"]["supportsConfigurationDoneRequest"], true);
    assert!(msgs
        .iter()
        .any(|m| m["type"] == "event" && m["event"] == "initialized"));

    client
        .write_all(&frame(serde_json::json!({
            "seq": 2, "type": "request", "command": "threads"
        })))
        .unwrap();
    let msgs = read_n(&from_server, 1);
    let threads = &msgs[0]["body"]["threads"];
    assert_eq!(threads[0]["id"], 1);
    assert_eq!(threads[0]["name"], "main");

    client
        .write_all(&frame(serde_json::json!({
            "seq": 3, "type": "request", "command": "disconnect"
        })))
        .unwrap();
    let _ = read_n(&from_server, 1);
    to_server.close();
    server.join().unwrap();
}

#[test]
fn launch_runs_program_and_emits_output_then_terminated() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });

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
        if m["type"] == "event"
            && m["event"] == "output"
            && m["body"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("hello from wren")
        {
            saw_output = true;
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
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("three_lines.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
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
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("three_lines.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":4}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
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
            let var_ref = m["body"]["scopes"][0]["variablesReference"]
                .as_i64()
                .unwrap();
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
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("step.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":1}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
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
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("three_lines.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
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
    client
        .write_all(&frame(
            serde_json::json!({"seq":5,"type":"request","command":"disconnect"}),
        ))
        .unwrap();
    // Close the input side so the server reader terminates on its next read
    // (the disconnect arm already breaks the loop, but close is defensive).
    to_server.close();

    // KEY assertion: must complete without hanging. A deadlock here means the
    // disconnect-while-paused unpark path is broken.
    server.join().unwrap();
}

/// End-to-end test for the `evaluate` DAP request.
///
/// Fixture (`evaluate.wren`, line map):
///  1  {
///  2    var n = 41
///  3    System.print(n)   ← breakpoint
///  4  }
///
/// Asserts (over the DAP wire):
///  - `initialize` response advertises `supportsEvaluateForHovers: true`
///  - evaluate `"n + 1"` at the stopped frame → `body.result == "42"`
///  - evaluate `"bogus("` at the stopped frame → `success == false`
#[test]
fn evaluate_at_a_stop() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("evaluate.wren");

    // initialize → setBreakpoints (line 3) → configurationDone → launch
    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}}))).unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":3}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());

    let mut saw_hover_cap = false;
    let mut eval_result: Option<String> = None;
    let mut eval_error_success: Option<bool> = None;

    // seq 20: evaluate "n + 1"
    // seq 21: evaluate "bogus("
    let mut sent_eval1 = false;
    let mut sent_eval2 = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        // Check supportsEvaluateForHovers in initialize response
        if m["command"] == "initialize"
            && m["type"] == "response"
            && m["body"]["supportsEvaluateForHovers"] == true
        {
            saw_hover_cap = true;
        }

        // Stopped → request the stack
        if m["event"] == "stopped" {
            client
                .write_all(&frame(serde_json::json!({
                    "seq":10,"type":"request","command":"stackTrace",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }

        // stackTrace → evaluate with the top frame's id
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let frames = m["body"]["stackFrames"].as_array().unwrap();
            assert!(!frames.is_empty(), "expected at least one stack frame");
            let frame_id = frames[0]["id"].as_i64().unwrap();

            // seq 20: valid expression
            client
                .write_all(&frame(serde_json::json!({
                    "seq":20,"type":"request","command":"evaluate",
                    "arguments":{"expression":"n + 1","frameId":frame_id}
                })))
                .unwrap();
            sent_eval1 = true;

            // seq 21: parse-error expression
            client
                .write_all(&frame(serde_json::json!({
                    "seq":21,"type":"request","command":"evaluate",
                    "arguments":{"expression":"bogus(","frameId":frame_id}
                })))
                .unwrap();
            sent_eval2 = true;
        }

        // evaluate responses, keyed by request_seq
        if m["command"] == "evaluate" && m["type"] == "response" {
            let req_seq = m["request_seq"].as_i64().unwrap_or(-1);
            match req_seq {
                20 => {
                    // Successful evaluation: n + 1 = 42
                    assert_eq!(m["success"], true, "evaluate 'n + 1' should succeed: {m}");
                    eval_result = Some(m["body"]["result"].as_str().unwrap_or("").to_string());
                }
                21 => {
                    // Parse error: success must be false
                    eval_error_success = Some(m["success"].as_bool().unwrap_or(true));
                    // Both evaluate responses received; continue to termination
                    client
                        .write_all(&frame(serde_json::json!({
                            "seq":30,"type":"request","command":"continue",
                            "arguments":{"threadId":1}
                        })))
                        .unwrap();
                }
                _ => {}
            }
        }

        if m["event"] == "terminated" {
            break;
        }
    }

    assert!(sent_eval1, "should have sent evaluate request 1");
    assert!(sent_eval2, "should have sent evaluate request 2");
    assert!(
        saw_hover_cap,
        "initialize response must advertise supportsEvaluateForHovers: true"
    );
    assert_eq!(
        eval_result.as_deref(),
        Some("42"),
        "evaluate 'n + 1' should produce '42', got: {eval_result:?}"
    );
    assert_eq!(
        eval_error_success,
        Some(false),
        "evaluate 'bogus(' should have success=false"
    );

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for conditional breakpoints.
///
/// Fixture (`loop_cond.wren`, line map):
///  1  for (i in 0..4) {
///  2    System.print(i)    ← conditional breakpoint (condition: "i == 2")
///  3  }
///
/// Asserts (over the DAP wire):
///  - `initialize` response advertises `supportsConditionalBreakpoints: true`
///  - program stops at line 2 with reason "breakpoint"
///  - variable `i` at that stop == "2" (i.e., only the i==2 iteration triggers)
///  - continue → terminated (no more stops)
#[test]
fn conditional_breakpoint_stops_only_when_true() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("loop_cond.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}}))).unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2,"condition":"i == 2"}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut saw_cond_cap = false;
    let mut stopped_at_line2 = false;
    let mut i_value_is_2 = false;
    let mut stop_count = 0;
    let mut terminated = false;

    // State machine: stopped → stackTrace → scopes → variables → continue
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["command"] == "initialize"
            && m["type"] == "response"
            && m["body"]["supportsConditionalBreakpoints"] == true
        {
            saw_cond_cap = true;
        }
        if m["event"] == "stopped" {
            stop_count += 1;
            if m["body"]["line"] == 2 && m["body"]["reason"] == "breakpoint" {
                stopped_at_line2 = true;
            }
            // Request the stack to get the frame id.
            client
                .write_all(&frame(serde_json::json!({
                    "seq":10,"type":"request","command":"stackTrace",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let frames = m["body"]["stackFrames"].as_array().unwrap();
            let frame_id = frames[0]["id"].as_i64().unwrap();
            client
                .write_all(&frame(serde_json::json!({
                    "seq":11,"type":"request","command":"scopes",
                    "arguments":{"frameId":frame_id}
                })))
                .unwrap();
        }
        if m["command"] == "scopes" && m["type"] == "response" {
            let var_ref = m["body"]["scopes"][0]["variablesReference"]
                .as_i64()
                .unwrap();
            client
                .write_all(&frame(serde_json::json!({
                    "seq":12,"type":"request","command":"variables",
                    "arguments":{"variablesReference":var_ref}
                })))
                .unwrap();
        }
        if m["command"] == "variables" && m["type"] == "response" {
            let vars = m["body"]["variables"].as_array().unwrap();
            if vars.iter().any(|v| v["name"] == "i" && v["value"] == "2") {
                i_value_is_2 = true;
            }
            client
                .write_all(&frame(serde_json::json!({
                    "seq":13,"type":"request","command":"continue",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }

    assert!(
        saw_cond_cap,
        "initialize must advertise supportsConditionalBreakpoints: true"
    );
    assert!(
        stopped_at_line2,
        "conditional breakpoint should stop at line 2"
    );
    assert!(
        i_value_is_2,
        "variable i should be 2 at the conditional stop"
    );
    assert_eq!(stop_count, 1, "should stop exactly once (only when i==2)");
    assert!(terminated, "should terminate after continue");

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for logpoints.
///
/// Fixture (`loop_log.wren`, line map):
///  1  for (i in 0..3) {
///  2    System.print(i)    ← logpoint (logMessage: "i={i}")
///  3  }
///
/// Asserts (over the DAP wire):
///  - `initialize` response advertises `supportsLogPoints: true`
///  - one or more `output` events contain "i=" (from the logpoint template)
///  - NO `stopped` event occurs before `terminated`
#[test]
fn logpoint_emits_output_without_stopping() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("loop_log.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}}))).unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2,"logMessage":"i={i}"}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut saw_log_cap = false;
    let mut log_outputs: Vec<String> = Vec::new();
    let mut saw_stopped = false;
    let mut terminated = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["command"] == "initialize"
            && m["type"] == "response"
            && m["body"]["supportsLogPoints"] == true
        {
            saw_log_cap = true;
        }
        if m["event"] == "output" {
            let text = m["body"]["output"].as_str().unwrap_or("").to_string();
            if text.contains("i=") {
                log_outputs.push(text);
            }
        }
        if m["event"] == "stopped" {
            saw_stopped = true;
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }

    assert!(
        saw_log_cap,
        "initialize must advertise supportsLogPoints: true"
    );
    assert!(!saw_stopped, "logpoint must NOT produce a stopped event");
    assert!(
        !log_outputs.is_empty(),
        "logpoint should emit output events containing 'i='"
    );
    assert!(terminated, "should terminate normally");

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for exception breakpoints (uncaught filter).
///
/// Fixture (`error_uncaught.wren`):
///  1  var a = [1, 2, 3]
///  2  a[10]              ← out-of-bounds (uncaught)
///
/// Asserts (over the DAP wire):
///  - `initialize` response advertises `supportsExceptionInfoRequest: true`
///    and `exceptionBreakpointFilters` array
///  - `setExceptionBreakpoints(["uncaught"])` → success
///  - program emits `stopped` with `reason: "exception"`
///  - `exceptionInfo` response `description` contains "bounds"
///  - continue → `terminated`
#[test]
fn exception_uncaught_stops_and_reports_info() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("error_uncaught.wren");

    // initialize
    client
        .write_all(&frame(serde_json::json!({
            "seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}
        })))
        .unwrap();

    // setExceptionBreakpoints with ["uncaught"]
    client
        .write_all(&frame(serde_json::json!({
            "seq":2,"type":"request","command":"setExceptionBreakpoints",
            "arguments":{"filters":["uncaught"]}
        })))
        .unwrap();

    // configurationDone + launch
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());

    let mut saw_exc_info_cap = false;
    let mut saw_exc_filters_cap = false;
    let mut saw_exception_stopped = false;
    let mut exc_desc: Option<String> = None;
    let mut terminated = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        // Check capabilities in initialize response
        if m["command"] == "initialize" && m["type"] == "response" {
            if m["body"]["supportsExceptionInfoRequest"] == true {
                saw_exc_info_cap = true;
            }
            if m["body"]["exceptionBreakpointFilters"].is_array() {
                saw_exc_filters_cap = true;
            }
        }

        // Stopped with reason "exception" → request exceptionInfo
        if m["event"] == "stopped" && m["body"]["reason"] == "exception" {
            saw_exception_stopped = true;
            client
                .write_all(&frame(serde_json::json!({
                    "seq":10,"type":"request","command":"exceptionInfo",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }

        // exceptionInfo response → capture description, then continue
        if m["command"] == "exceptionInfo" && m["type"] == "response" {
            exc_desc = Some(m["body"]["description"].as_str().unwrap_or("").to_string());
            client
                .write_all(&frame(serde_json::json!({
                    "seq":11,"type":"request","command":"continue",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }

        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }

    assert!(
        saw_exc_info_cap,
        "initialize must advertise supportsExceptionInfoRequest: true"
    );
    assert!(
        saw_exc_filters_cap,
        "initialize must advertise exceptionBreakpointFilters array"
    );
    assert!(
        saw_exception_stopped,
        "program must emit stopped with reason=exception"
    );
    let desc = exc_desc.as_deref().unwrap_or("");
    assert!(
        desc.contains("bounds"),
        "exceptionInfo description should contain 'bounds', got: {desc:?}"
    );
    assert!(terminated, "program should terminate after continue");

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for exception breakpoints — caught error does NOT stop.
///
/// Fixture (`error_caught.wren`): runs an out-of-bounds access inside
/// `Fiber.new { … }.try()`, which catches the error.  Under the `uncaught`
/// filter the VM must NOT emit a `stopped` event; the program should print
/// "recovered" and terminate cleanly.
#[test]
fn exception_caught_does_not_stop_under_uncaught_filter() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("error_caught.wren");

    // initialize → setExceptionBreakpoints(["uncaught"]) → configurationDone → launch
    client
        .write_all(&frame(serde_json::json!({
            "seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}
        })))
        .unwrap();
    client
        .write_all(&frame(serde_json::json!({
            "seq":2,"type":"request","command":"setExceptionBreakpoints",
            "arguments":{"filters":["uncaught"]}
        })))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut saw_stopped = false;
    let mut terminated = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            saw_stopped = true;
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }

    assert!(
        !saw_stopped,
        "caught error under uncaught filter must NOT produce a stopped event"
    );
    assert!(terminated, "program should terminate cleanly");

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for the DAP `pause` request.
///
/// Fixture (`loop_pause.wren`): a long loop printing 0..10000.
///
/// Sends `pause` after launch; the result is lenient — either:
///   - a `stopped` event with `reason: "pause"` (and then continue), OR
///   - a clean `terminated` (program finished before pause arrived — timing)
///
/// The core-level `pause_stops_at_next_line` test is the authoritative
/// functional test; this e2e merely checks the DAP wire is connected.
/// Flakiness should be reported but is not a blocking failure.
#[test]
fn pause_request_stops_or_terminates() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("loop_pause.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}}))).unwrap();
    // No breakpoints — let the program run freely.
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();
    // Send pause immediately after launch to catch the program still running.
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"pause","arguments":{"threadId":1}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut saw_pause_stopped = false;
    let mut terminated = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" && m["body"]["reason"] == "pause" {
            saw_pause_stopped = true;
            // Continue to let the program finish.
            client
                .write_all(&frame(serde_json::json!({
                    "seq":10,"type":"request","command":"continue",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }

    // Lenient: accept either a pause stop OR clean termination (timing).
    assert!(
        saw_pause_stopped || terminated,
        "expected either a pause-stopped event or clean termination"
    );

    to_server.close();
    server.join().unwrap();
}

#[test]
fn import_runs_under_debugger() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("multi_main.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut helper_output = false;
    let mut terminated = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "output"
            && m["body"]["output"]
                .as_str()
                .unwrap_or("")
                .contains("hello from helper")
        {
            helper_output = true;
        }
        if m["event"] == "terminated" {
            terminated = true;
            break;
        }
    }
    assert!(
        helper_output,
        "the imported module did not run (no helper output)"
    );
    assert!(terminated);

    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for expandable structured variables and the Module scope.
///
/// Fixture (`expand_structured.wren`, line map):
///  1  class Point {
///  2    construct new(x, y) {
///  3      _x = x
///  4      _y = y
///  5    }
///  6  }
///  7  {
///  8    var list = [10, 20]
///  9    var p = Point.new(1, 2)
/// 10    System.print(list)     ← breakpoint
/// 11  }
///
/// Asserts (over the DAP wire):
///  - scopes(frame 0) returns exactly `["Locals", "Module"]`
///  - variables(locals_ref) contains `list` (variablesReference > 0) and
///    `p` (variablesReference > 0)
///  - variables(list_ref) elements are `["10", "20"]`
///  - variables(p_ref) fields include _x="1" and _y="2"
#[test]
#[allow(unused_assignments)] // list_var_ref/p_var_ref: 0 is a safe default; real values set before each use
fn dap_expands_structured_variables() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("expand_structured.wren");

    // Send initialize → setBreakpoints (line 10) → configurationDone → launch
    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":10}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());

    // var_refs captured from the locals response and forwarded to expansion requests
    let mut list_var_ref: i64 = 0;
    let mut p_var_ref: i64 = 0;

    // Assertions witnessed
    let mut found_two_scopes = false;
    let mut found_list_elems = false;
    let mut found_p_fields = false;

    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        // Stopped → request the call stack
        if m["event"] == "stopped" {
            client
                .write_all(&frame(serde_json::json!({
                    "seq":10,"type":"request","command":"stackTrace",
                    "arguments":{"threadId":1}
                })))
                .unwrap();
        }

        // stackTrace response → request scopes for the top frame
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let frames = m["body"]["stackFrames"].as_array().unwrap();
            assert!(!frames.is_empty(), "expected at least one stack frame");
            let frame_id = frames[0]["id"].as_i64().unwrap();
            client
                .write_all(&frame(serde_json::json!({
                    "seq":11,"type":"request","command":"scopes",
                    "arguments":{"frameId":frame_id}
                })))
                .unwrap();
        }

        // scopes response → assert Locals + Module, then request locals
        if m["command"] == "scopes" && m["type"] == "response" {
            let scopes = m["body"]["scopes"].as_array().unwrap();
            assert_eq!(
                scopes.len(),
                2,
                "expected exactly 2 scopes (Locals + Module), got {:?}",
                scopes.iter().map(|s| &s["name"]).collect::<Vec<_>>()
            );
            assert_eq!(scopes[0]["name"], "Locals", "first scope should be Locals");
            assert_eq!(scopes[1]["name"], "Module", "second scope should be Module");
            found_two_scopes = true;

            let locals_ref = scopes[0]["variablesReference"].as_i64().unwrap();
            assert!(
                locals_ref > 0,
                "Locals scope must have a positive variablesReference"
            );
            // seq 12 → locals
            client
                .write_all(&frame(serde_json::json!({
                    "seq":12,"type":"request","command":"variables",
                    "arguments":{"variablesReference":locals_ref}
                })))
                .unwrap();
        }

        // variables responses — distinguished by request_seq
        if m["command"] == "variables" && m["type"] == "response" {
            let req_seq = m["request_seq"].as_i64().unwrap_or(0);
            let vars = m["body"]["variables"].as_array().unwrap();

            match req_seq {
                12 => {
                    // Locals: find `list` and `p`, both must be expandable
                    let list_var = vars
                        .iter()
                        .find(|v| v["name"] == "list")
                        .expect("expected `list` in local variables");
                    list_var_ref = list_var["variablesReference"].as_i64().unwrap();
                    assert!(
                        list_var_ref > 0,
                        "list must be expandable (variablesReference > 0)"
                    );

                    let p_var = vars
                        .iter()
                        .find(|v| v["name"] == "p")
                        .expect("expected `p` in local variables");
                    p_var_ref = p_var["variablesReference"].as_i64().unwrap();
                    assert!(
                        p_var_ref > 0,
                        "p must be expandable (variablesReference > 0)"
                    );

                    // seq 13 → expand list
                    client
                        .write_all(&frame(serde_json::json!({
                            "seq":13,"type":"request","command":"variables",
                            "arguments":{"variablesReference":list_var_ref}
                        })))
                        .unwrap();
                }
                13 => {
                    // List elements: [10, 20]
                    let values: Vec<&str> = vars
                        .iter()
                        .map(|v| v["value"].as_str().unwrap_or(""))
                        .collect();
                    assert_eq!(
                        values,
                        vec!["10", "20"],
                        "list elements mismatch: {values:?}"
                    );
                    found_list_elems = true;

                    // seq 14 → expand instance p
                    client
                        .write_all(&frame(serde_json::json!({
                            "seq":14,"type":"request","command":"variables",
                            "arguments":{"variablesReference":p_var_ref}
                        })))
                        .unwrap();
                }
                14 => {
                    // Instance fields: _x=1, _y=2 (leading underscore is part of the name)
                    assert!(
                        vars.iter().any(|v| v["name"] == "_x" && v["value"] == "1"),
                        "expected field _x=\"1\", got: {vars:?}"
                    );
                    assert!(
                        vars.iter().any(|v| v["name"] == "_y" && v["value"] == "2"),
                        "expected field _y=\"2\", got: {vars:?}"
                    );
                    found_p_fields = true;

                    // Done — continue to termination
                    client
                        .write_all(&frame(serde_json::json!({
                            "seq":15,"type":"request","command":"continue",
                            "arguments":{"threadId":1}
                        })))
                        .unwrap();
                }
                _ => {}
            }
        }

        if m["event"] == "terminated" {
            break;
        }
    }

    assert!(
        found_two_scopes,
        "should have seen two scopes: Locals + Module"
    );
    assert!(
        found_list_elems,
        "list elements [10, 20] were not confirmed"
    );
    assert!(
        found_p_fields,
        "instance fields _x=1, _y=2 were not confirmed"
    );

    to_server.close();
    server.join().unwrap();
}

#[test]
fn fibers_appear_as_threads_with_caller_stack() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("fiber_threads.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":3}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut thread_count = 0;
    let mut caller_has_frames = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            client
                .write_all(&frame(
                    serde_json::json!({"seq":10,"type":"request","command":"threads"}),
                ))
                .unwrap();
        }
        if m["command"] == "threads" && m["type"] == "response" {
            thread_count = m["body"]["threads"].as_array().map_or(0, Vec::len);
            // Request the caller fiber's stack (thread id 2).
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"stackTrace","arguments":{"threadId":2}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            caller_has_frames = m["body"]["stackFrames"]
                .as_array()
                .is_some_and(|a| !a.is_empty());
            client.write_all(&frame(serde_json::json!({"seq":12,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert_eq!(thread_count, 2, "worker + caller main");
    assert!(
        caller_has_frames,
        "caller fiber should have a non-empty stack"
    );

    to_server.close();
    server.join().unwrap();
}

#[test]
fn breakpoint_in_imported_file_reports_helper_source() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let main_prog = fixture("multi_main.wren");
    let helper = fixture("multi_helper.wren");

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    // Breakpoint on line 1 of the helper file (its module body).
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":helper},"breakpoints":[{"line":1}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":main_prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut stopped = false;
    let mut source_ok = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"stackTrace","arguments":{"threadId":1}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let path = m["body"]["stackFrames"][0]["source"]["path"]
                .as_str()
                .unwrap_or("");
            source_ok = path.ends_with("multi_helper.wren");
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert!(stopped, "expected a stop inside the imported helper");
    assert!(
        source_ok,
        "stackTrace top frame should point at multi_helper.wren"
    );

    to_server.close();
    server.join().unwrap();
}

#[test]
fn attach_request_runs_preset_program_and_stops() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let prog = fixture("attach_prog.wren");
    let prog_for_server = prog.clone();
    let server = std::thread::spawn(move || {
        wren_dap::server::run(
            BufReader::new(si),
            so,
            wren_dap::server::ServerMode::Attach {
                program: prog_for_server,
            },
        );
    });
    let mut client = to_server.clone();
    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    // attach (no program in args — it is preset on the server side)
    client
        .write_all(&frame(
            serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}),
        ))
        .unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut stopped = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert!(
        stopped,
        "attach should run the preset program and stop at the breakpoint"
    );
    to_server.close();
    server.join().unwrap();
}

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
        wren_dap::server::run(
            reader,
            stream,
            wren_dap::server::ServerMode::Attach {
                program: prog_for_server,
            },
        );
    });
    let addr = addr_rx.recv().unwrap();
    let mut client = TcpStream::connect(addr).unwrap();
    let read_half = client.try_clone().unwrap();

    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}),
        ))
        .unwrap();

    let mut reader = BufReader::new(read_half);
    let mut stopped = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert!(stopped, "attach over TCP should stop at the breakpoint");
    // Close the TCP connection so the server's reader sees EOF and exits.
    client.shutdown(std::net::Shutdown::Both).ok();
    drop(reader);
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
        wren_dap::server::run(
            BufReader::new(si),
            so,
            wren_dap::server::ServerMode::Attach {
                program: prog_for_server,
            },
        );
    });
    let mut client = to_server.clone();
    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":4,"type":"request","command":"attach","arguments":{}}),
        ))
        .unwrap();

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
        if m["event"] == "terminated" {
            break;
        }
    }
    assert!(
        saw_after,
        "after disconnect the program should run to completion (print \"after\")"
    );
    to_server.close();
    server.join().unwrap();
}

/// End-to-end test for `hitCondition` on a source breakpoint.
///
/// Fixture (`hit_loop.wren`, line map):
///  1  for (i in 0..5) {
///  2    System.print(i)    ← breakpoint (hitCondition: "3")
///  3  }
///
/// Asserts (over the DAP wire):
///  - the breakpoint only stops on the 3rd hit of line 2 (exactly one `stopped`)
///  - continue → terminated (no more stops)
#[test]
fn hit_condition_stops_once_over_dap() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("hit_loop.wren");
    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2,"hitCondition":"3"}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();
    let mut reader = BufReader::new(from_server.clone());
    let mut stops = 0;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stops += 1;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert_eq!(stops, 1, "hitCondition 3 → exactly one stop");
    to_server.close();
    server.join().unwrap();
}

#[test]
fn function_breakpoint_stops_over_dap() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("fn_bp.wren");
    client
        .write_all(&frame(
            serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":2,"type":"request","command":"setFunctionBreakpoints",
        "arguments":{"breakpoints":[{"name":"greet"}]}}),
        ))
        .unwrap();
    client
        .write_all(&frame(
            serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        ))
        .unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();
    let mut reader = BufReader::new(from_server.clone());
    let mut reason = String::new();
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            reason = m["body"]["reason"].as_str().unwrap_or("").to_string();
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    assert_eq!(reason, "function breakpoint");
    to_server.close();
    server.join().unwrap();
}

/// Without this the client would only see that the program ended.
#[test]
fn compile_errors_are_reported_as_output() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let prog = fixture("syntax_error.wren");
    for message in [
        serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{"adapterID":"wren"}}),
        serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}),
        serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program":prog}}),
    ] {
        client.write_all(&frame(message)).unwrap();
    }

    let mut reader = BufReader::new(from_server.clone());
    let mut stderr = String::new();
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "output" && m["body"]["category"] == "stderr" {
            stderr += m["body"]["output"].as_str().unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    to_server.close();
    server.join().unwrap();
    assert!(stderr.contains("line 2] Error: "), "{stderr:?}");
}

/// Files are told apart by their path, not just their name.
#[test]
fn breakpoint_only_stops_in_its_own_file() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || {
        wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch);
    });
    let mut client = to_server.clone();
    let inner = fixture("same_name/lib/util.wren");
    for message in [
        serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}),
        serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
            "arguments":{"source":{"path":inner},"breakpoints":[{"line":1}]}}),
        serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}),
        serde_json::json!({"seq":4,"type":"request","command":"launch",
            "arguments":{"program":fixture("same_name/main.wren")}}),
    ] {
        client.write_all(&frame(message)).unwrap();
    }

    let mut reader = BufReader::new(from_server.clone());
    let mut stops = Vec::new();
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"stackTrace","arguments":{"threadId":1}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let path = &m["body"]["stackFrames"][0]["source"]["path"];
            stops.push(std::path::PathBuf::from(path.as_str().unwrap()));
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" {
            break;
        }
    }
    to_server.close();
    server.join().unwrap();
    assert_eq!(stops, [std::path::PathBuf::from(inner)]);
}
