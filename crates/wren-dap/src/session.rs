//! Driver + VM-thread orchestration.

use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;

use serde_json::{json, Value};
use wren_core::vm::{
    Breakpoints, CWrenVm, DebugSession, Detach, ExceptionFilters, FunctionBreakpoints, Pause,
};

use crate::protocol::{error_response, event, response_with_seq, Seq};
use crate::server::{write, Writer};

/// Shared map from Wren module name to the absolute source path it loaded from.
/// Filled on launch (main module) and on each import load; read by
/// `setBreakpoints` (path→name) and `stackTrace` (name→path).
#[derive(Clone, Default)]
pub struct ModuleRegistry(Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>);

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn record(&self, name: &str, path: &str) {
        self.0
            .lock()
            .unwrap()
            .insert(name.to_string(), path.to_string());
    }
    pub fn path_for(&self, name: &str) -> Option<String> {
        self.0.lock().unwrap().get(name).cloned()
    }
}

/// Commands the reader thread forwards to the driver.
pub enum DriverCommand {
    Launch { program: String },
    Continue { request: Value },
    Threads { request: Value },
    StackTrace { request: Value },
    Scopes { request: Value },
    Variables { request: Value },
    Evaluate { request: Value },
    Next { request: Value },
    StepIn { request: Value },
    StepOut { request: Value },
    ExceptionInfo { request: Value },
    Detach,
    Disconnect,
}

/// The shared handles the driver thread needs: the client connection plus the
/// debug state the request handlers on the main thread mutate concurrently.
/// Every field is a cheap clonable handle to shared state.
#[derive(Clone)]
pub struct DriverContext {
    pub writer: Writer,
    pub seq: Arc<Seq>,
    pub breakpoints: Breakpoints,
    pub pause: Pause,
    pub exc_filters: ExceptionFilters,
    pub registry: ModuleRegistry,
    pub detach: Detach,
    pub function_breakpoints: FunctionBreakpoints,
}

/// Spawn the driver thread. Owns the `DebugSession` once a program is launched.
pub fn spawn_driver(ctx: DriverContext) -> Sender<DriverCommand> {
    let (tx, rx) = channel::<DriverCommand>();
    std::thread::spawn(move || {
        // The handlers below reach for these four by name; the rest of the
        // context is only forwarded to `launch`.
        let DriverContext {
            writer,
            seq,
            registry,
            detach,
            ..
        } = ctx.clone();
        let mut session: Option<DebugSession> = None;
        // NOTE: This loop only observes commands while the driver is blocked here
        // in `rx.recv()`.  While a program is RUNNING — i.e., the driver is
        // blocked inside `run_until_stop` → `wait_event()` — an incoming command
        // or `Sender` drop is NOT seen until the VM next parks at a stop.  The
        // graceful attach `disconnect` avoids this: it routes `Detach`, which
        // (from a parked stop) unparks the VM and pumps it to completion.  A bare
        // EOF / `Sender` drop while running still relies on process exit reaping
        // the detached VM thread, not on channel close.
        while let Ok(cmd) = rx.recv() {
            match cmd {
                DriverCommand::Launch { program } => {
                    session = Some(launch(&ctx, &program));
                    run_until_stop(&writer, &seq, session.as_ref().unwrap());
                }
                DriverCommand::Continue { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.resume();
                        run_until_stop(&writer, &seq, s);
                    }
                }
                DriverCommand::Threads { request } => {
                    let threads = session
                        .as_ref()
                        .map(DebugSession::threads)
                        .unwrap_or_default();
                    let arr: Vec<Value> = if threads.is_empty() {
                        vec![json!({ "id": 1, "name": "main" })]
                    } else {
                        threads
                            .iter()
                            .map(|t| json!({ "id": t.id, "name": t.name }))
                            .collect()
                    };
                    write(
                        &writer,
                        &response_with_seq(&seq, &request, json!({ "threads": arr })),
                    );
                }
                DriverCommand::StackTrace { request } => {
                    let thread_id = request["arguments"]["threadId"].as_i64().unwrap_or(1);
                    let frames = session
                        .as_ref()
                        .map(|s| s.stack_trace(thread_id))
                        .unwrap_or_default();
                    let stack_frames: Vec<Value> = frames
                        .iter()
                        .map(|f| {
                            let source = match registry.path_for(&f.module) {
                                Some(path) => {
                                    json!({ "name": format!("{}.wren", f.module), "path": path })
                                }
                                None => json!({ "name": f.module }),
                            };
                            json!({
                                "id": f.id,
                                "name": f.name,
                                "line": f.line,
                                "column": 0,
                                "source": source,
                            })
                        })
                        .collect();
                    let total = stack_frames.len();
                    write(
                        &writer,
                        &response_with_seq(
                            &seq,
                            &request,
                            json!({
                                "stackFrames": stack_frames,
                                "totalFrames": total,
                            }),
                        ),
                    );
                }
                DriverCommand::Scopes { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0);
                    let scopes = session
                        .as_ref()
                        .map(|s| s.scopes(frame_id))
                        .unwrap_or_default();
                    let arr: Vec<Value> = scopes.iter().map(|sc| json!({
                        "name": sc.name, "variablesReference": sc.var_ref, "expensive": false
                    })).collect();
                    write(
                        &writer,
                        &response_with_seq(&seq, &request, json!({ "scopes": arr })),
                    );
                }
                DriverCommand::Variables { request } => {
                    let reference = request["arguments"]["variablesReference"]
                        .as_i64()
                        .unwrap_or(0);
                    let vars = session
                        .as_ref()
                        .map(|s| s.variables(reference))
                        .unwrap_or_default();
                    let arr: Vec<Value> = vars
                        .iter()
                        .map(|v| {
                            json!({
                                "name": v.name, "value": v.value, "variablesReference": v.var_ref
                            })
                        })
                        .collect();
                    write(
                        &writer,
                        &response_with_seq(&seq, &request, json!({ "variables": arr })),
                    );
                }
                DriverCommand::Evaluate { request } => {
                    let args = &request["arguments"];
                    let expr = args["expression"].as_str().unwrap_or("");
                    let frame_id = args["frameId"].as_i64().unwrap_or(0);
                    let resp = match session.as_ref().map(|s| s.evaluate(frame_id, expr)) {
                        Some(Ok(out)) => response_with_seq(
                            &seq,
                            &request,
                            json!({
                                "result": out.result,
                                "variablesReference": out.var_ref,
                            }),
                        ),
                        Some(Err(msg)) => error_response(&seq, &request, &msg),
                        None => error_response(&seq, &request, "no active session"),
                    };
                    write(&writer, &resp);
                }
                DriverCommand::Next { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_over();
                        run_until_stop(&writer, &seq, s);
                    }
                }
                DriverCommand::StepIn { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_in();
                        run_until_stop(&writer, &seq, s);
                    }
                }
                DriverCommand::StepOut { request } => {
                    write(&writer, &response_with_seq(&seq, &request, json!({})));
                    if let Some(s) = session.as_ref() {
                        s.step_out();
                        run_until_stop(&writer, &seq, s);
                    }
                }
                DriverCommand::ExceptionInfo { request } => {
                    let desc = session
                        .as_ref()
                        .map_or_else(|| "<no error>".to_string(), DebugSession::exception_info);
                    write(
                        &writer,
                        &response_with_seq(
                            &seq,
                            &request,
                            json!({
                                "exceptionId": "RuntimeError",
                                "description": desc,
                                "breakMode": "always",
                                "details": { "message": desc }
                            }),
                        ),
                    );
                }
                DriverCommand::Detach => {
                    detach.request();
                    if let Some(s) = session.as_ref() {
                        s.resume();
                        run_until_stop(&writer, &seq, s);
                    }
                    break;
                }
                DriverCommand::Disconnect => break,
            }
        }
    });
    tx
}

/// Spawn the VM thread for `program` and return the controller session.
fn launch(ctx: &DriverContext, program: &str) -> DebugSession {
    let DriverContext {
        writer,
        seq,
        breakpoints,
        pause,
        exc_filters,
        registry,
        detach,
        function_breakpoints,
    } = ctx;
    let source = std::fs::read_to_string(program).unwrap_or_default();
    let module = std::path::Path::new(program)
        .file_stem()
        .map_or_else(|| "main".to_string(), |s| s.to_string_lossy().into_owned());

    // Record the main module's path so stackTrace can resolve it.
    let prog_abs = std::fs::canonicalize(program).map_or_else(
        |_| program.to_string(),
        |p| p.to_string_lossy().into_owned(),
    );
    registry.record(&module, &prog_abs);

    // Imports resolve relative to the program's directory.
    let base_dir = std::path::Path::new(program).parent().map_or_else(
        || std::path::PathBuf::from("."),
        std::path::Path::to_path_buf,
    );

    let (session, hook) = DebugSession::new_with_handles(
        breakpoints.clone(),
        pause.clone(),
        exc_filters.clone(),
        detach.clone(),
        function_breakpoints.clone(),
    );

    let out_writer = writer.clone();
    let out_seq = seq.clone();
    let (error_writer, error_seq) = (writer.clone(), seq.clone());
    let reg = registry.clone();
    std::thread::spawn(move || {
        let write_fn = move |text: &str| {
            write(
                &out_writer,
                &event(
                    &out_seq,
                    "output",
                    json!({
                        "category": "stdout",
                        "output": text,
                    }),
                ),
            );
        };
        let resolve_dir = base_dir.clone();
        let load_dir = base_dir.clone();
        let load_reg = reg.clone();
        let mut vm = CWrenVm::with_modules(
            write_fn,
            move |importer: &str, name: &str| {
                // Mirror the CLI: ./ and ../ resolve relative to the importer dir;
                // bare names pass through (loaded relative to the program dir).
                if name.starts_with("./") || name.starts_with("../") {
                    let importer_dir = std::path::Path::new(importer)
                        .parent()
                        .map_or_else(|| resolve_dir.clone(), std::path::Path::to_path_buf);
                    Some(importer_dir.join(name).to_string_lossy().into_owned())
                } else {
                    Some(name.to_string())
                }
            },
            move |name: &str| {
                let path = load_dir.join(format!("{name}.wren"));
                match std::fs::read_to_string(&path) {
                    Ok(src) => {
                        let abs = std::fs::canonicalize(&path).map_or_else(
                            |_| path.to_string_lossy().into_owned(),
                            |p| p.to_string_lossy().into_owned(),
                        );
                        load_reg.record(name, &abs);
                        Some(src)
                    }
                    Err(_) => None,
                }
            },
        );
        vm.attach_debugger(hook);
        // Runtime errors show up as stops, but nothing else reports these.
        if let Err(error) = vm.interpret(&module, &source) {
            write(
                &error_writer,
                &event(
                    &error_seq,
                    "output",
                    json!({ "category": "stderr", "output": format!("{error}\n") }),
                ),
            );
        }
        vm.detach_debugger();
    });

    session
}

/// Pump the event stream until a stop or termination. Forwards `Output` events
/// to the DAP client as `output` events; emits `stopped` (with reason from the
/// event) on a breakpoint/step hit; emits `terminated` + `exited` on program end.
fn run_until_stop(writer: &Writer, seq: &Arc<Seq>, session: &DebugSession) {
    loop {
        match session.wait_event() {
            wren_core::vm::DebugStop::Output { text, category } => {
                write(
                    writer,
                    &event(
                        seq,
                        "output",
                        json!({ "category": category, "output": text }),
                    ),
                );
            }
            wren_core::vm::DebugStop::Stopped { line, reason } => {
                // `threadId: 1` is correct, not a placeholder: fibers are
                // enumerated with the current one first, so the fiber we
                // stopped in always has id 1. Resuming and stepping are global
                // (all fibers share one execution point), so the client's
                // selected thread never changes which fiber this refers to.
                write(
                    writer,
                    &event(
                        seq,
                        "stopped",
                        json!({
                            "reason": reason, "threadId": 1, "line": line, "allThreadsStopped": true,
                        }),
                    ),
                );
                return;
            }
            wren_core::vm::DebugStop::Terminated => {
                write(writer, &event(seq, "terminated", json!({})));
                write(writer, &event(seq, "exited", json!({ "exitCode": 0 })));
                return;
            }
        }
    }
}

/// Read the `program` field from a `launch` request's arguments.
pub fn launch_program(request: &Value) -> Option<String> {
    request["arguments"]["program"]
        .as_str()
        .map(ToString::to_string)
}
