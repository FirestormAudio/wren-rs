//! DAP server: reads requests, answers stateless ones, forwards the rest.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use wren_core::vm::{BreakpointSpec, Breakpoints, ExceptionFilters, Pause};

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
    let breakpoints = Breakpoints::new(std::collections::HashSet::new());
    let pause = Pause::new();
    let exc_filters = ExceptionFilters::new();
    let registry = crate::session::ModuleRegistry::new();
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone(), pause.clone(), exc_filters.clone(), registry.clone());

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
                    "supportsEvaluateForHovers": true,
                    "supportsConditionalBreakpoints": true,
                    "supportsLogPoints": true,
                    "supportsExceptionInfoRequest": true,
                    "exceptionBreakpointFilters": [
                        { "filter": "all", "label": "All Runtime Errors", "default": false },
                        { "filter": "uncaught", "label": "Uncaught Errors", "default": true }
                    ]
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
                let path = args["source"]["path"].as_str().unwrap_or("");
                let module = std::path::Path::new(path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !path.is_empty() && !module.is_empty() {
                    let abs = std::fs::canonicalize(path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| path.to_string());
                    registry.record(&module, &abs);
                }
                let specs: std::collections::HashMap<i32, BreakpointSpec> = args["breakpoints"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|b| {
                        let line = b["line"].as_i64()? as i32;
                        let spec = if let Some(log) = b["logMessage"].as_str() {
                            BreakpointSpec::with_log(log)
                        } else if let Some(cond) = b["condition"].as_str().filter(|c| !c.is_empty()) {
                            BreakpointSpec::with_condition(cond)
                        } else {
                            BreakpointSpec::plain()
                        };
                        Some((line, spec))
                    }).collect())
                    .unwrap_or_default();
                let verified: Vec<Value> = args["breakpoints"].as_array()
                    .map(|a| a.iter().filter_map(|b| {
                        let line = b["line"].as_i64()?;
                        Some(json!({"verified": true, "line": line}))
                    }).collect())
                    .unwrap_or_default();
                breakpoints.set_for_module(module, specs);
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
            "setExceptionBreakpoints" => {
                let filters = message["arguments"]["filters"].as_array().cloned().unwrap_or_default();
                let has = |name: &str| filters.iter().any(|f| f.as_str() == Some(name));
                exc_filters.set(has("all"), has("uncaught"));
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
            "exceptionInfo" => {
                let _ = driver.send(DriverCommand::ExceptionInfo { request: message.clone() });
            }
            "pause" => {
                pause.request();
                write(&writer, &response_with_seq(&seq, &message, json!({})));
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
