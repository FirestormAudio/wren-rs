//! DAP server: reads requests, answers stateless ones, forwards the rest.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use wren_core::vm::{BreakpointSpec, Breakpoints, ExceptionFilters, FnBreakInput, Pause};

use crate::protocol::{event, req_command, response_with_seq, Seq};
use crate::session::{spawn_driver, DriverCommand, DriverContext};

/// How the DAP server obtains the program to debug.
pub enum ServerMode {
    /// Program comes from the `launch` request (stdio adapter).
    Launch,
    /// Program is preset by the host; the `attach` request triggers the run (TCP).
    Attach { program: String },
}

/// Shared, frame-serializing writer for all outgoing messages.
pub type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// Emit one framed message through the shared writer.
pub fn write(writer: &Writer, message: &Value) {
    let mut w = writer.lock().unwrap();
    let _ = crate::codec::write_message(&mut *w, message);
}

/// Host a one-shot attach DAP server: bind `addr`, accept one client, and run
/// the attach-mode server for `program` over the socket. Returns the bound
/// address (useful when `addr` has port 0). Blocks until the session ends.
///
/// On `disconnect` the debugger detaches and the program continues unobserved.
/// Completion is best-effort: this returns once the client disconnects, so a
/// caller that exits immediately may let process teardown reap the still-running
/// program before it finishes. Keep the process alive if completion matters.
pub fn serve_tcp(
    addr: std::net::SocketAddr,
    program: String,
) -> std::io::Result<std::net::SocketAddr> {
    let listener = std::net::TcpListener::bind(addr)?;
    let bound = listener.local_addr()?;
    eprintln!("wren-dap: attach server listening on {bound}");
    let (stream, _peer) = listener.accept()?;
    let reader = std::io::BufReader::new(stream.try_clone()?);
    run(reader, stream, ServerMode::Attach { program });
    Ok(bound)
}

/// Run the DAP message loop until `disconnect` or EOF.
pub fn run(mut reader: impl BufRead, writer: impl Write + Send + 'static, mode: ServerMode) {
    let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
    let seq = Arc::new(Seq::new());
    let breakpoints = Breakpoints::new(std::collections::HashSet::new());
    let pause = Pause::new();
    let exc_filters = ExceptionFilters::new();
    let registry = crate::session::ModuleRegistry::new();
    let detach = wren_core::vm::Detach::new();
    let function_breakpoints = wren_core::vm::FunctionBreakpoints::new();
    let driver = spawn_driver(DriverContext {
        writer: writer.clone(),
        seq: seq.clone(),
        breakpoints: breakpoints.clone(),
        pause: pause.clone(),
        exc_filters: exc_filters.clone(),
        registry: registry.clone(),
        detach: detach.clone(),
        function_breakpoints: function_breakpoints.clone(),
    });
    let attach_program = match &mode {
        ServerMode::Attach { program } => Some(program.clone()),
        ServerMode::Launch => None,
    };

    loop {
        let message = match crate::codec::read_message(&mut reader) {
            Ok(Some(m)) => m,
            Ok(None) => break, // EOF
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
                write(
                    &writer,
                    &response_with_seq(
                        &seq,
                        &message,
                        json!({
                            "supportsConfigurationDoneRequest": true,
                            "supportsEvaluateForHovers": true,
                            "supportsConditionalBreakpoints": true,
                            "supportsLogPoints": true,
                            "supportsHitConditionalBreakpoints": true,
                            "supportsFunctionBreakpoints": true,
                            "supportsExceptionInfoRequest": true,
                            "exceptionBreakpointFilters": [
                                { "filter": "all", "label": "All Runtime Errors", "default": false },
                                { "filter": "uncaught", "label": "Uncaught Errors", "default": true }
                            ]
                        }),
                    ),
                );
                write(&writer, &event(&seq, "initialized", Value::Null));
            }
            "threads" => {
                let _ = driver.send(DriverCommand::Threads {
                    request: message.clone(),
                });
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
                        .map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned());
                    registry.record(&module, &abs);
                }
                let specs: std::collections::HashMap<i32, BreakpointSpec> = args["breakpoints"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|b| {
                                let line = b["line"].as_i64()? as i32;
                                let mut spec = if let Some(log) = b["logMessage"].as_str() {
                                    BreakpointSpec::with_log(log)
                                } else if let Some(cond) =
                                    b["condition"].as_str().filter(|c| !c.is_empty())
                                {
                                    BreakpointSpec::with_condition(cond)
                                } else {
                                    BreakpointSpec::plain()
                                };
                                if let Some(hc) =
                                    b["hitCondition"].as_str().filter(|c| !c.is_empty())
                                {
                                    spec = spec.with_hit_condition(hc);
                                }
                                Some((line, spec))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let verified: Vec<Value> = args["breakpoints"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|b| {
                                let line = b["line"].as_i64()?;
                                Some(json!({"verified": true, "line": line}))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                breakpoints.set_for_module(module, specs);
                write(
                    &writer,
                    &response_with_seq(&seq, &message, json!({"breakpoints": verified})),
                );
            }
            "setFunctionBreakpoints" => {
                let arr = message["arguments"]["breakpoints"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let inputs: Vec<FnBreakInput> = arr
                    .iter()
                    .filter_map(|b| {
                        let name = b["name"].as_str()?.to_string();
                        Some(FnBreakInput {
                            name,
                            condition: b["condition"].as_str().map(ToString::to_string),
                            hit_condition: b["hitCondition"].as_str().map(ToString::to_string),
                        })
                    })
                    .collect();
                let verified: Vec<Value> =
                    arr.iter().map(|_| json!({ "verified": true })).collect();
                function_breakpoints.set_inputs(inputs);
                write(
                    &writer,
                    &response_with_seq(&seq, &message, json!({ "breakpoints": verified })),
                );
            }
            "launch" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if let Some(program) = crate::session::launch_program(&message) {
                    let _ = driver.send(DriverCommand::Launch { program });
                }
            }
            "attach" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if let Some(program) = attach_program.clone() {
                    let _ = driver.send(DriverCommand::Launch { program });
                }
            }
            "stackTrace" => {
                let _ = driver.send(DriverCommand::StackTrace {
                    request: message.clone(),
                });
            }
            "scopes" => {
                let _ = driver.send(DriverCommand::Scopes {
                    request: message.clone(),
                });
            }
            "variables" => {
                let _ = driver.send(DriverCommand::Variables {
                    request: message.clone(),
                });
            }
            "evaluate" => {
                let _ = driver.send(DriverCommand::Evaluate {
                    request: message.clone(),
                });
            }
            "next" => {
                let _ = driver.send(DriverCommand::Next {
                    request: message.clone(),
                });
            }
            "stepIn" => {
                let _ = driver.send(DriverCommand::StepIn {
                    request: message.clone(),
                });
            }
            "stepOut" => {
                let _ = driver.send(DriverCommand::StepOut {
                    request: message.clone(),
                });
            }
            "continue" => {
                let _ = driver.send(DriverCommand::Continue {
                    request: message.clone(),
                });
            }
            "setExceptionBreakpoints" => {
                let filters = message["arguments"]["filters"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let has = |name: &str| filters.iter().any(|f| f.as_str() == Some(name));
                exc_filters.set(has("all"), has("uncaught"));
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
            "exceptionInfo" => {
                let _ = driver.send(DriverCommand::ExceptionInfo {
                    request: message.clone(),
                });
            }
            "pause" => {
                pause.request();
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
            "disconnect" => {
                write(&writer, &response_with_seq(&seq, &message, json!({})));
                if attach_program.is_some() {
                    let _ = driver.send(DriverCommand::Detach);
                } else {
                    let _ = driver.send(DriverCommand::Disconnect);
                }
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
