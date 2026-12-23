//! The VM side of a debug session: decides when to stop, and then answers the
//! controller until it resumes the program.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, Sender};

use super::breakpoints::*;
use super::eval::{eval_expression, eval_node, eval_value_to_string, to_prim, truthy};
use super::inspect::Stop;
use super::program::{NewLine, Program, Resume};
use super::session::{DebugCommand, DebugEvent, OutputWriter};

/// VM-thread side of a debug session. Install with [`install`](super::install) (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting. Other VMs have to call [`line`](Self::line) and
/// [`error`](Self::error) themselves. Dropping it tells the controller that the
/// program ended.
pub struct DebugHook {
    pub(super) breakpoints: Breakpoints,
    pub(super) cmd_rx: Receiver<DebugCommand>,
    pub(super) event_tx: Sender<DebugEvent>,
    /// Lines for which a condition-error warning has already been emitted.
    /// `insert` returns true only the first time for each line → one warning.
    pub(super) warned_lines: HashSet<i32>,
    /// Shared pause flag; set by the controller via [`Pause::request`].
    pub(super) pause: Pause,
    /// Shared exception-breakpoint filters; read by the error hook.
    pub(super) exc_filters: ExceptionFilters,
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
            cmd_rx,
            event_tx,
            warned_lines: HashSet::new(),
            pause,
            exc_filters,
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

impl DebugHook {
    /// True once the controller detached. Then the program no longer has to tell
    /// anything.
    pub fn is_detached(&self) -> bool {
        self.detach.taken()
    }

    /// Another line is about to run. Returns how to go on if this stopped the
    /// program, which ends the step that was in progress.
    pub fn line<P: Program>(&mut self, program: &P, at: NewLine<'_>) -> Option<Resume> {
        if self.is_detached() {
            return None;
        }
        let is_entry_stop = at
            .entered
            .is_some_and(|signature| self.stops_in_function(program, signature));
        let is_breakpoint = self.stops_at_line(program, at.module, at.line);
        let is_paused = self.pause.take();
        let reason = if is_entry_stop {
            "function breakpoint"
        } else if is_breakpoint {
            "breakpoint"
        } else if is_paused {
            "pause"
        } else if at.stepped {
            "step"
        } else {
            return None;
        };
        Some(self.stop(program, at.line, reason))
    }

    /// A fiber fails, but did not unwind yet. Decides per the filters whether to
    /// stop, and returns how to go on if so. `is_caught` is whether a `Fiber.try`
    /// catches the error.
    pub fn error<P: Program>(&mut self, program: &P, is_caught: bool) -> Option<Resume> {
        let (all, uncaught) = self.exc_filters.snapshot();
        if self.is_detached() || !(all || uncaught && !is_caught) {
            return None;
        }
        let fibers = program.fibers().into_iter();
        let mut frames = fibers.flat_map(|fiber| program.frames(fiber));
        let line = frames.next().map_or(-1, |(_, info)| info.line);
        self.stop(program, line, "exception");
        // A step would end somewhere in the code that handles the error.
        Some(Resume::Continue)
    }

    /// Notify the controller and service its commands until it resumes the program.
    fn stop<P: Program>(&mut self, program: &P, line: i32, reason: &'static str) -> Resume {
        let mut stop = Stop::new(program);
        let _ = self.event_tx.send(DebugEvent::Stopped { line, reason });
        loop {
            let answer = match self.cmd_rx.recv() {
                Ok(DebugCommand::Threads) => DebugEvent::Threads(stop.threads()),
                Ok(DebugCommand::StackTrace { thread_id }) => {
                    DebugEvent::StackTrace(stop.stack_trace(thread_id))
                }
                Ok(DebugCommand::Scopes { frame_id }) => DebugEvent::Scopes(stop.scopes(frame_id)),
                Ok(DebugCommand::Variables { var_ref }) => {
                    DebugEvent::Variables(stop.variables(var_ref))
                }
                Ok(DebugCommand::Evaluate { frame_id, expr }) => {
                    DebugEvent::Evaluate(match stop.frame(frame_id) {
                        Some(frame) => eval_expression(&mut stop, frame, &expr),
                        None => Err("unknown frame".to_string()),
                    })
                }
                Ok(DebugCommand::ExceptionInfo) => {
                    let error = program.error().map(|error| program.render(error));
                    DebugEvent::ExceptionInfo(error.unwrap_or_else(|| "<no error>".to_string()))
                }
                Ok(DebugCommand::StepOver) => return Resume::StepOver,
                Ok(DebugCommand::StepIn) => return Resume::StepIn,
                Ok(DebugCommand::StepOut) => return Resume::StepOut,
                Ok(DebugCommand::Continue) | Err(_) => return Resume::Continue,
            };
            let _ = self.event_tx.send(answer);
        }
    }

    /// Whether a breakpoint stops the program at this line. Logpoints only write
    /// their message.
    fn stops_at_line<P: Program>(&mut self, program: &P, module: &str, line: i32) -> bool {
        let Some(spec) = self.breakpoints.spec(module, line) else {
            return false;
        };
        // An error in the condition doesn't stop, but warns once.
        let condition = match &spec.condition {
            None => Ok(true),
            Some(Err(msg)) => Err(msg.clone()),
            Some(Ok(ast)) => eval_node(program, program.top_frame(), ast)
                .and_then(|value| to_prim(program, value))
                .map(|value| truthy(&value)),
        };
        match condition {
            Ok(true) => {}
            Ok(false) => return false,
            Err(msg) => {
                self.warn_condition_once(line, &msg);
                return false;
            }
        }
        if let Some(condition) = spec.hit_condition {
            // Only lines with a hitCondition are counted.
            let count = self.count_hit(HitKey::Line(module.to_string(), line));
            if !condition.hits(count) {
                return false;
            }
        }
        let Some(segments) = &spec.log_segments else {
            return true;
        };
        let text = format_logpoint(program, segments);
        let _ = self.event_tx.send(DebugEvent::Output {
            text,
            category: "stdout",
        });
        false
    }

    /// Whether any function breakpoint fires for the just-entered function.
    fn stops_in_function<P: Program>(&mut self, program: &P, signature: &str) -> bool {
        for spec in self.function_breakpoints.snapshot() {
            if !spec.matcher.matches(signature) {
                continue;
            }
            let condition = match &spec.condition {
                None => true,
                Some(Err(_)) => false,
                Some(Ok(ast)) => eval_node(program, program.top_frame(), ast)
                    .and_then(|value| to_prim(program, value))
                    .is_ok_and(|value| truthy(&value)),
            };
            if !condition {
                continue;
            }
            let hits = spec.hit_condition.is_none_or(|condition| {
                condition.hits(self.count_hit(HitKey::Func(signature.to_string())))
            });
            if hits {
                return true;
            }
        }
        false
    }

    fn count_hit(&mut self, key: HitKey) -> u32 {
        let count = self.hit_counts.entry(key).or_insert(0);
        *count += 1;
        *count
    }

    /// Emit a one-time condition-error warning for `line` via the event channel.
    fn warn_condition_once(&mut self, line: i32, msg: &str) {
        if self.warned_lines.insert(line) {
            let text = format!("breakpoint condition error at line {line}: {msg}\n");
            let _ = self.event_tx.send(DebugEvent::Output {
                text,
                category: "stderr",
            });
        }
    }
}

impl Drop for DebugHook {
    fn drop(&mut self) {
        let _ = self.event_tx.send(DebugEvent::Terminated);
    }
}

/// Evaluate all segments of a logpoint message and concatenate into a single
/// string ending in `\n`. Expression eval errors render as `<error: msg>`.
fn format_logpoint<P: Program>(program: &P, segments: &[LogSeg]) -> String {
    let mut out = String::new();
    for segment in segments {
        match segment {
            LogSeg::Text(text) => out.push_str(text),
            LogSeg::Expr(ast) => match eval_node(program, program.top_frame(), ast) {
                Ok(value) => out.push_str(&eval_value_to_string(program, &value)),
                Err(msg) => {
                    let _ = write!(out, "<error: {msg}>");
                }
            },
        }
    }
    out.push('\n');
    out
}
