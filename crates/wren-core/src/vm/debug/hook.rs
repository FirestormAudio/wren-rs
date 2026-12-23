//! The VM side of a debug session: decides when to stop, and then answers the
//! controller until it resumes the program.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::os::raw::c_uchar;
use std::sync::mpsc::{Receiver, Sender};

use super::super::ffi::{self, ObjFiber, WrenVM};
use super::breakpoints::*;
use super::eval::{eval_expression, eval_node, eval_value_to_string, to_prim, truthy};
use super::info;
use super::inspect::{build_scopes, build_variables, collect_frames, cstr, RefTarget};
use super::session::{DebugCommand, DebugEvent, OutputWriter, ThreadInfo};

thread_local! {
    static HOOK: RefCell<Option<DebugHook>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy)]
pub(super) enum StepKind {
    Over,
    Into,
    Out,
}

#[derive(Clone, Copy)]
pub(super) struct StepMode {
    pub(super) kind: StepKind,
    pub(super) start_depth: usize,
}

/// VM-thread side of a debug session. Install with [`install`] (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting.
pub struct DebugHook {
    pub(super) breakpoints: Breakpoints,
    /// Per-frame last-seen line (indexed by call depth − 1).  Keeping this
    /// per-frame prevents the post-return continuation at the call site from
    /// re-firing after a callee has dirtied the single shared last_line.
    pub(super) last_lines: Vec<i32>,
    /// Call depth observed on the previous hook invocation, used to detect
    /// frame entry so the new slot can be reset.
    pub(super) last_depth: usize,
    pub(super) step: Option<StepMode>,
    pub(super) cmd_rx: Receiver<DebugCommand>,
    pub(super) event_tx: Sender<DebugEvent>,
    /// Per-stop variablesReference table. Cleared and reset to 1 at the
    /// start of each pause so cached Value handles (valid only while parked)
    /// are never reused across stops.
    pub(super) ref_table: HashMap<i64, RefTarget>,
    pub(super) next_ref: i64,
    /// Per-stop enumeration of the current fiber + its caller chain.
    /// Thread id = index + 1 (the current fiber is always id 1). Reset each stop.
    pub(super) threads: Vec<u64>,
    /// Per-stop map of DAP frameId -> (fiber pointer, frame index). Reset each stop.
    pub(super) frame_table: HashMap<i64, (u64, i32)>,
    pub(super) next_frame_id: i64,
    /// Lines for which a condition-error warning has already been emitted.
    /// `insert` returns true only the first time for each line → one warning.
    pub(super) warned_lines: HashSet<i32>,
    /// Shared pause flag; set by the controller via [`Pause::request`].
    pub(super) pause: Pause,
    /// Shared exception-breakpoint filters; read by the error hook.
    pub(super) exc_filters: ExceptionFilters,
    /// The pending error Value handle while stopped at an exception (else None).
    pub(super) error_value: Option<u64>,
    /// Per-run hit counter (breakpoint line / function name). NOT reset per stop.
    pub(super) hit_counts: HashMap<HitKey, u32>,
    /// Sticky detach signal; when set the hook returns immediately.
    pub(super) detach: Detach,
    /// Active function breakpoints (checked on frame entry).
    pub(super) function_breakpoints: FunctionBreakpoints,
}

impl DebugHook {
    pub(super) fn new(
        cmd_rx: Receiver<DebugCommand>,
        event_tx: Sender<DebugEvent>,
        breakpoints: Breakpoints,
        pause: Pause,
        exc_filters: ExceptionFilters,
        detach: Detach,
        function_breakpoints: FunctionBreakpoints,
    ) -> Self {
        Self {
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
            hit_counts: HashMap::new(),
            detach,
            function_breakpoints,
        }
    }

    /// A cloneable writer that forwards VM text output into this session's
    /// event stream as `Output` events. Wire [`OutputWriter::write`] as the
    /// VM's `write_fn` so `System.print` output (and, via
    /// [`OutputWriter::error`], compile/runtime errors) reach the controller
    /// in real time — otherwise a debug session's stdout vanishes, since the
    /// hook itself only emits output for logpoints/condition warnings.
    pub fn output_writer(&self) -> OutputWriter {
        OutputWriter {
            tx: self.event_tx.clone(),
        }
    }
}

/// Key for the persistent per-run hit counter.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum HitKey {
    Line(String, i32),
    Func(String),
}

/// Service inspection/step commands while parked at a stop. Returns when the
/// controller resumes (Continue / a step / channel close). `depth` is the
/// current call depth, used to seed step modes.
pub(super) fn serve_commands(vm: *mut WrenVM, hook: &mut DebugHook, depth: usize) {
    loop {
        match hook.cmd_rx.recv() {
            Ok(DebugCommand::Threads) => {
                // A lone fiber is the main fiber — keep the long-standing "main"
                // label; only label fibers "fiber N" when there is a caller chain.
                let single = hook.threads.len() == 1;
                let threads: Vec<ThreadInfo> = (0..hook.threads.len())
                    .map(|i| ThreadInfo {
                        id: (i + 1) as i64,
                        name: if single {
                            "main".to_string()
                        } else {
                            format!("fiber {}", i + 1)
                        },
                    })
                    .collect();
                let _ = hook.event_tx.send(DebugEvent::Threads(threads));
            }
            Ok(DebugCommand::StackTrace { thread_id }) => {
                let frames = match thread_fiber(hook, thread_id) {
                    Some(fp) => {
                        let mut frames = collect_frames(fp as *mut ObjFiber);
                        for (i, fr) in frames.iter_mut().enumerate() {
                            fr.id = alloc_frame_id(hook, fp, i as i32);
                        }
                        frames
                    }
                    None => Vec::new(),
                };
                let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
            }
            Ok(DebugCommand::Scopes { frame_id }) => {
                let scopes = match hook.frame_table.get(&frame_id).copied() {
                    Some((fp, frame)) => build_scopes(hook, fp, frame),
                    None => Vec::new(),
                };
                let _ = hook.event_tx.send(DebugEvent::Scopes(scopes));
            }
            Ok(DebugCommand::Variables { var_ref }) => {
                let vars = build_variables(vm, hook, var_ref);
                let _ = hook.event_tx.send(DebugEvent::Variables(vars));
            }
            Ok(DebugCommand::Evaluate { frame_id, expr }) => {
                let r = match hook.frame_table.get(&frame_id).copied() {
                    Some((fp, frame)) => {
                        eval_expression(vm, fp as *mut ObjFiber, hook, frame, &expr)
                    }
                    None => Err("unknown frame".to_string()),
                };
                let _ = hook.event_tx.send(DebugEvent::Evaluate(r));
            }
            Ok(DebugCommand::ExceptionInfo) => {
                let text = match hook.error_value {
                    Some(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, h) }),
                    None => "<no error>".to_string(),
                };
                let _ = hook.event_tx.send(DebugEvent::ExceptionInfo(text));
            }
            Ok(DebugCommand::StepOver) => {
                hook.step = Some(StepMode {
                    kind: StepKind::Over,
                    start_depth: depth,
                });
                break;
            }
            Ok(DebugCommand::StepIn) => {
                hook.step = Some(StepMode {
                    kind: StepKind::Into,
                    start_depth: depth,
                });
                break;
            }
            Ok(DebugCommand::StepOut) => {
                hook.step = Some(StepMode {
                    kind: StepKind::Out,
                    start_depth: depth,
                });
                break;
            }
            Ok(DebugCommand::Continue) => break,
            Err(_) => break,
        }
    }
}

pub(super) extern "C" fn debug_hook_trampoline(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    _ip: *mut c_uchar,
) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        if hook.detach.taken() {
            return;
        }
        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        let depth = unsafe { ffi::shimDebugFrameCount(fiber) } as usize;
        if depth == 0 {
            return;
        }

        // Extend per-frame last-line table as calls deepen.
        while hook.last_lines.len() < depth {
            hook.last_lines.push(-1);
        }
        // On a new call (depth increased), reset the callee slot so its first
        // line isn't accidentally deduped against a previous invocation.
        let entered = depth > hook.last_depth;
        if entered {
            hook.last_lines[depth - 1] = -1;
        }
        hook.last_depth = depth;

        // Function breakpoint: on frame entry, match the new frame's function name.
        let fn_bp_hit = if entered {
            let sig = cstr(unsafe { ffi::shimDebugFrameName(fiber, depth as i32 - 1) });
            function_breakpoint_hit(vm, fiber, hook, &sig)
        } else {
            false
        };

        let frame_last = hook.last_lines[depth - 1];
        // Skip line 0 (synthetic trailer instructions like EndModule) and negative
        // lines (invalid/unknown), and deduplicate same-line revisits — unless a
        // function breakpoint just fired on entry (which must not be skipped).
        if !fn_bp_hit && (line <= 0 || line == frame_last) {
            return;
        }
        hook.last_lines[depth - 1] = line;

        // Read the spec for this line once (one lock + one clone per hit).
        // Use the top frame's module so breakpoints are per-(module, line).
        let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, depth as i32 - 1) });
        let spec = hook.breakpoints.spec(&module, line);
        let bp_hit = match &spec {
            None => false,
            Some(spec) => {
                // 1. Condition (absent → true; error → don't break, warn once).
                let cond_ok = match &spec.condition {
                    None => true,
                    Some(Err(msg)) => {
                        warn_condition_once(hook, line, msg);
                        false
                    }
                    Some(Ok(ast)) => match eval_node(vm, fiber, 0, ast).and_then(to_prim) {
                        Ok(p) => truthy(&p),
                        Err(msg) => {
                            warn_condition_once(hook, line, &msg);
                            false
                        }
                    },
                };
                if !cond_ok {
                    false
                } else {
                    // 2. This hit counts; test the hitCondition (only touch the
                    //    counter when a hitCondition is present).
                    let hit_ok = match spec.hit_condition {
                        None => true,
                        Some(hc) => {
                            let c = hook
                                .hit_counts
                                .entry(HitKey::Line(module.clone(), line))
                                .or_insert(0);
                            *c += 1;
                            hc.hits(*c)
                        }
                    };
                    if !hit_ok {
                        false
                    } else if let Some(segs) = &spec.log_segments {
                        // 3a. Logpoint: emit (gated by condition + hitCondition), never stop.
                        let text = format_logpoint(vm, fiber, segs);
                        let _ = hook.event_tx.send(DebugEvent::Output {
                            text,
                            category: "stdout",
                        });
                        false
                    } else {
                        // 3b. Plain / conditional breakpoint: stop.
                        true
                    }
                }
            }
        };
        let step_hit = match hook.step {
            Some(s) => match s.kind {
                StepKind::Over => depth <= s.start_depth,
                StepKind::Into => true,
                StepKind::Out => depth < s.start_depth,
            },
            None => false,
        };
        let pause_hit = hook.pause.take();
        if !bp_hit && !step_hit && !pause_hit && !fn_bp_hit {
            return;
        }
        hook.step = None; // any stop clears an in-progress step
        let reason = if fn_bp_hit {
            "function breakpoint"
        } else if bp_hit {
            "breakpoint"
        } else if pause_hit {
            "pause"
        } else {
            "step"
        };

        // Reset per-stop inspection state (ref table + fiber enumeration).
        reset_stop_state(hook, fiber);

        // Pause: notify the controller and service commands until resumed.
        let _ = hook.event_tx.send(DebugEvent::Stopped { line, reason });
        serve_commands(vm, hook, depth);
    });
}

/// Whether any function breakpoint fires for the just-entered frame named `sig`.
/// Evaluates the (optional) condition against the entered frame and applies the
/// (optional) hitCondition against a per-run counter.
pub(super) fn function_breakpoint_hit(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    sig: &str,
) -> bool {
    for spec in hook.function_breakpoints.snapshot() {
        if !spec.matcher.matches(sig) {
            continue;
        }
        let cond_ok = match &spec.condition {
            None => true,
            Some(Err(_)) => false,
            Some(Ok(ast)) => matches!(
                eval_node(vm, fiber, 0, ast)
                    .and_then(to_prim)
                    .map(|p| truthy(&p)),
                Ok(true)
            ),
        };
        if !cond_ok {
            continue;
        }
        let hit_ok = match spec.hit_condition {
            None => true,
            Some(hc) => {
                let c = hook
                    .hit_counts
                    .entry(HitKey::Func(sig.to_string()))
                    .or_insert(0);
                *c += 1;
                hc.hits(*c)
            }
        };
        if hit_ok {
            return true;
        }
    }
    false
}

/// Fires from the patched `RUNTIME_ERROR()` macro at a runtime error, before the
/// fiber unwinds. Decides whether to break (per the filters) and, if so, parks
/// exactly like a line stop. Reuses the same thread-local `HOOK`; the line hook
/// has already returned by the time an instruction errors, so the borrows never
/// nest.
pub(super) extern "C" fn debug_error_hook_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        if hook.detach.taken() {
            return;
        }
        let (all, uncaught) = hook.exc_filters.snapshot();
        if !all && !uncaught {
            return; // exceptions disabled → propagate normally
        }
        let should_stop = if all {
            true // `all` breaks on every runtime error
        } else {
            // `uncaught` only: break iff no Fiber.try would catch it.
            let caught = unsafe { ffi::shimDebugFiberErrorIsCaught(fiber) } != 0;
            !caught
        };
        if !should_stop {
            return;
        }

        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        let depth = unsafe { ffi::shimDebugFrameCount(fiber) } as usize;

        // Reset per-stop inspection state (ref table + fiber enumeration).
        reset_stop_state(hook, fiber);
        hook.error_value = Some(unsafe { ffi::shimDebugFiberError(fiber) });

        let _ = hook.event_tx.send(DebugEvent::Stopped {
            line,
            reason: "exception",
        });
        serve_commands(vm, hook, depth);

        // Stepping at an exception stop is treated as resume; drop any step mode
        // so it can't leak into a caught fiber that keeps running.
        hook.step = None;
        hook.error_value = None;
    });
}

/// True iff a debug hook is installed on the current thread. The compiler only
/// records debug info for locals and classes while it is.
pub(crate) fn is_attached() -> bool {
    HOOK.with(|h| h.borrow().is_some())
}

/// Install `hook` on the current thread and register the global trampoline.
///
/// The trampoline is process-global and is never uninstalled at the C level;
/// behavior is gated entirely on thread-local state, so reinstalling the same
/// trampoline from many threads is safe.
pub fn install(hook: DebugHook) {
    HOOK.with(|h| *h.borrow_mut() = Some(hook));
    unsafe {
        // `wrenDebugHook` is a single C global written here from each attaching
        // thread. The writes race, but every write stores the identical pointer
        // value, and a racing reader sees either NULL or this trampoline (which
        // no-ops unless the reading thread has its own `HOOK` set) — so the race
        // is benign. Only ever active under `--features debug`.
        ffi::shimSetDebugHook(Some(debug_hook_trampoline));
        ffi::shimSetDebugErrorHook(Some(debug_error_hook_trampoline));
    }
}

/// Clear the current thread's hook and signal termination to the controller.
pub fn uninstall() {
    HOOK.with(|h| {
        if let Some(hook) = h.borrow_mut().take() {
            let _ = hook.event_tx.send(DebugEvent::Terminated);
        }
    });
    info::clear();
}

/// Emit a one-time condition-error warning for `line` via the hook's event channel.
/// Uses `warned_lines` to ensure each line emits at most one warning per session.
pub(super) fn warn_condition_once(hook: &mut DebugHook, line: i32, msg: &str) {
    if hook.warned_lines.insert(line) {
        let text = format!("breakpoint condition error at line {line}: {msg}\n");
        let _ = hook.event_tx.send(DebugEvent::Output {
            text,
            category: "stderr",
        });
    }
}

/// Evaluate all segments of a logpoint message and concatenate into a single
/// string ending in `\n`. Expression eval errors render as `<error: msg>`.
pub(super) fn format_logpoint(vm: *mut WrenVM, fiber: *mut ObjFiber, segs: &[LogSeg]) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg {
            LogSeg::Text(t) => out.push_str(t),
            LogSeg::Expr(ast) => match eval_node(vm, fiber, 0, ast) {
                Ok(v) => out.push_str(&eval_value_to_string(vm, &v)),
                Err(msg) => {
                    let _ = write!(out, "<error: {msg}>");
                }
            },
        }
    }
    out.push('\n');
    out
}

/// Reset all per-stop inspection state and enumerate the fiber list.
/// Called at the start of every stop (line hook and error hook).
pub(super) fn reset_stop_state(hook: &mut DebugHook, fiber: *mut ObjFiber) {
    hook.ref_table.clear();
    hook.next_ref = 1;
    hook.threads.clear();
    let mut f = fiber;
    let mut guard = 0;
    while !f.is_null() && guard < 1024 {
        hook.threads.push(f as u64);
        f = unsafe { ffi::shimDebugFiberCaller(f) };
        guard += 1;
    }
    hook.frame_table.clear();
    hook.next_frame_id = 0;
}

/// Resolve a DAP thread id (1-based) to its fiber pointer.
pub(super) fn thread_fiber(hook: &DebugHook, thread_id: i64) -> Option<u64> {
    if thread_id < 1 {
        return None;
    }
    hook.threads.get((thread_id - 1) as usize).copied()
}

/// Allocate a frameId for (fiber, frame) and remember it for this stop.
pub(super) fn alloc_frame_id(hook: &mut DebugHook, fiber: u64, frame: i32) -> i64 {
    let id = hook.next_frame_id;
    hook.next_frame_id += 1;
    hook.frame_table.insert(id, (fiber, frame));
    id
}
