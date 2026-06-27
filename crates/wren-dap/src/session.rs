//! Driver + VM-thread orchestration.

use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use serde_json::{json, Value};
use wren_core::vm::{Breakpoints, CWrenVm, DebugSession};

use crate::protocol::{event, response_with_seq, Seq};
use crate::server::{write, Writer};

/// Commands the reader thread forwards to the driver.
pub enum DriverCommand {
    Launch { program: String },
    Continue { request: Value },
    StackTrace { request: Value },
    Scopes { request: Value },
    Variables { request: Value },
    Next { request: Value },
    StepIn { request: Value },
    StepOut { request: Value },
    Disconnect,
}

/// Spawn the driver thread. Owns the `DebugSession` once a program is launched.
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints) -> Sender<DriverCommand> {
    let (tx, rx) = channel::<DriverCommand>();
    std::thread::spawn(move || {
        let mut session: Option<DebugSession> = None;
        // NOTE: This loop only observes commands while the driver is blocked here
        // in `rx.recv()`.  While a program is RUNNING — i.e., the driver is
        // blocked inside `run_until_stop` → `DebugSession::wait_stopped()` — a
        // `Disconnect` command or `Sender` drop is NOT seen until the VM next
        // parks at a stop.  Termination of a still-running program therefore
        // relies on process exit reaping the detached VM thread, not on channel
        // close.  This is acceptable for the single-shot `launch` MVP.
        while let Ok(cmd) = rx.recv() {
            match cmd {
                DriverCommand::Launch { program } => {
                    session = Some(launch(&writer, &seq, &breakpoints, &program));
                    run_until_stop(&writer, &seq, session.as_ref().unwrap(), "breakpoint");
                }
                DriverCommand::Continue { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.resume();
                        run_until_stop(&writer, &seq, s, "breakpoint");
                    }
                }
                DriverCommand::StackTrace { request } => {
                    let frames = session.as_ref().map(|s| s.stack_trace()).unwrap_or_default();
                    let stack_frames: Vec<Value> = frames.iter().enumerate().map(|(i, f)| json!({
                        "id": i as i64,
                        "name": f.name,
                        "line": f.line,
                        "column": 0,
                    })).collect();
                    let total = stack_frames.len();
                    write(&writer, &response_with_seq(&seq, &request, json!({
                        "stackFrames": stack_frames,
                        "totalFrames": total,
                    })));
                }
                DriverCommand::Scopes { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0);
                    write(&writer, &response_with_seq(&seq, &request, json!({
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
                    write(&writer, &response_with_seq(&seq, &request, json!({
                        "variables": vars,
                    })));
                }
                DriverCommand::Next { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_over();
                        run_until_stop(&writer, &seq, s, "step");
                    }
                }
                DriverCommand::StepIn { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_in();
                        run_until_stop(&writer, &seq, s, "step");
                    }
                }
                DriverCommand::StepOut { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_out();
                        run_until_stop(&writer, &seq, s, "step");
                    }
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

/// Block until the next stop. Emits `stopped` with the given `reason` or, on
/// termination, `terminated` + `exited`.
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

/// Read the `program` field from a `launch` request's arguments.
pub fn launch_program(request: &Value) -> Option<String> {
    request["arguments"]["program"].as_str().map(|s| s.to_string())
}
