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
                    "supportsConfigurationDoneRequest": true,
                    "supportsEvaluateForHovers": true
                })));
                write(&writer, &event(&seq, "initialized", Value::Null));
            }
            "threads" => {
                write(&writer, &response_with_seq(&seq, &message, json!({
                    "threads": [{"id": 1, "name": "main"}]
                })));
            }
            "configurationDone" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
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
            "launch" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if let Some(program) = crate::session::launch_program(&message) {
                    let _ = driver.send(DriverCommand::Launch { program });
                }
            }
            "stackTrace" => { let _ = driver.send(DriverCommand::StackTrace { request: message.clone() }); }
            "scopes" => { let _ = driver.send(DriverCommand::Scopes { request: message.clone() }); }
            "variables" => { let _ = driver.send(DriverCommand::Variables { request: message.clone() }); }
            "evaluate" => { let _ = driver.send(DriverCommand::Evaluate { request: message.clone() }); }
            "next" => { let _ = driver.send(DriverCommand::Next { request: message.clone() }); }
            "stepIn" => { let _ = driver.send(DriverCommand::StepIn { request: message.clone() }); }
            "stepOut" => { let _ = driver.send(DriverCommand::StepOut { request: message.clone() }); }
            "continue" => {
                let _ = driver.send(DriverCommand::Continue { request: message.clone() });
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
