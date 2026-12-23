//! The controller side of a debug session.

use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::breakpoints::{Breakpoints, Detach, ExceptionFilters, FunctionBreakpoints, Pause};
use super::hook::DebugHook;

/// One DAP "thread" — a live Wren fiber (current or a suspended caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    /// DAP thread id (1-based; the current fiber is always id 1).
    pub id: i64,
    /// Human-readable fiber name (e.g. `"fiber 1"`, `"fiber 2"`).
    pub name: String,
}

/// One call-stack frame captured at a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    /// The function's debug name (may be empty).
    pub name: String,
    /// Source line of the frame's current instruction.
    pub line: i32,
    /// Name of the module this frame's function belongs to ("" for core).
    pub module: String,
    /// DAP frame id, assigned per stop by stack_trace; resolves to (fiber, frame).
    pub id: i64,
}

/// A variable with a name, rendered value, and variablesReference.
/// `var_ref == 0` means the variable is a leaf (not expandable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    /// The variable's source name.
    pub name: String,
    /// The variable's rendered value (e.g. `"10"`, `"true"`, `"null"`, `"[Foo]"`).
    pub value: String,
    /// DAP variablesReference: 0 = leaf, >0 = expandable.
    pub var_ref: i64,
}

/// A debug scope (e.g. "Locals" or "Module") with its variablesReference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Human-readable scope name ("Locals", "Module", …).
    pub name: String,
    /// DAP variablesReference — pass to `variables()` to get the contents.
    pub var_ref: i64,
}

/// The result of evaluating an expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalOutcome {
    /// The rendered value (e.g. `"41"`, `"true"`, `"null"`, `"[Foo]"`).
    pub result: String,
    /// DAP variablesReference: 0 = leaf, >0 = expandable (list/map/instance).
    pub var_ref: i64,
}

pub(super) enum DebugCommand {
    Threads,
    StackTrace { thread_id: i64 },
    Scopes { frame_id: i64 },
    Variables { var_ref: i64 },
    Evaluate { frame_id: i64, expr: String },
    ExceptionInfo,
    Continue,
    StepOver,
    StepIn,
    StepOut,
}

pub(super) enum DebugEvent {
    Stopped {
        line: i32,
        reason: &'static str,
    },
    Output {
        text: String,
        category: &'static str,
    },
    Threads(Vec<ThreadInfo>),
    StackTrace(Vec<FrameInfo>),
    Scopes(Vec<Scope>),
    Variables(Vec<Variable>),
    Evaluate(Result<EvalOutcome, String>),
    ExceptionInfo(String),
    Terminated,
}

/// An outcome from pumping the debug event stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugStop {
    /// The VM stopped at a breakpoint or step; `line` is the source line,
    /// `reason` is `"breakpoint"` or `"step"`.
    Stopped {
        /// Source line where execution stopped.
        line: i32,
        /// Stop reason (`"breakpoint"` or `"step"`).
        reason: &'static str,
    },
    /// An asynchronous diagnostic message (e.g. a condition-error warning).
    Output {
        /// The message text (may include a trailing newline).
        text: String,
        /// DAP output category (`"stdout"`, `"stderr"`, `"console"`, …).
        category: &'static str,
    },
    /// The program finished; no more events will be delivered.
    Terminated,
}

/// Forwards VM output into a [`DebugSession`]'s event stream as `Output`
/// events. Obtain one from [`DebugHook::output_writer`]. Cloneable so the same
/// session can receive both the VM's `write_fn` stdout and out-of-band errors.
#[derive(Clone)]
pub struct OutputWriter {
    pub(super) tx: Sender<DebugEvent>,
}

impl OutputWriter {
    /// Forward `text` as stdout (the VM's `System.print` sink).
    pub fn write(&self, text: &str) {
        let _ = self.tx.send(DebugEvent::Output {
            text: text.to_string(),
            category: "stdout",
        });
    }

    /// Forward `text` as stderr (e.g. a compile/runtime error the embedder
    /// caught out of band, like a failed `interpret`).
    pub fn error(&self, text: &str) {
        let _ = self.tx.send(DebugEvent::Output {
            text: text.to_string(),
            category: "stderr",
        });
    }
}

/// Controller side of a debug session. Lives on the driver thread.
pub struct DebugSession {
    pub(super) cmd_tx: Sender<DebugCommand>,
    pub(super) event_rx: Receiver<DebugEvent>,
}

impl DebugSession {
    /// Create a controller + hook pair that breaks on the given source lines.
    pub fn new(breakpoints: HashSet<i32>) -> (DebugSession, DebugHook) {
        Self::new_with_breakpoints(Breakpoints::new(breakpoints))
    }

    /// Create a controller + hook pair sharing an existing `Breakpoints` handle,
    /// so breakpoints can be updated at runtime through that handle.
    /// Uses a fresh [`Pause`] handle (not exposed to the caller).
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
        Self::new_with_handles(
            breakpoints,
            Pause::new(),
            ExceptionFilters::new(),
            Detach::new(),
            FunctionBreakpoints::new(),
        )
    }

    /// Full constructor: breakpoints + a [`Pause`] handle + [`ExceptionFilters`] +
    /// [`Detach`] + [`FunctionBreakpoints`].
    pub fn new_with_handles(
        breakpoints: Breakpoints,
        pause: Pause,
        exc_filters: ExceptionFilters,
        detach: Detach,
        function_breakpoints: FunctionBreakpoints,
    ) -> (DebugSession, DebugHook) {
        let (cmd_tx, cmd_rx) = channel();
        let (event_tx, event_rx) = channel();
        (
            DebugSession { cmd_tx, event_rx },
            DebugHook::new(
                cmd_rx,
                event_tx,
                breakpoints,
                pause,
                exc_filters,
                detach,
                function_breakpoints,
            ),
        )
    }

    /// Pump the next debug event (stop / async output / termination).
    pub fn wait_event(&self) -> DebugStop {
        match self.event_rx.recv() {
            Ok(DebugEvent::Stopped { line, reason }) => DebugStop::Stopped { line, reason },
            Ok(DebugEvent::Output { text, category }) => DebugStop::Output { text, category },
            _ => DebugStop::Terminated,
        }
    }

    /// Block until the VM stops at a breakpoint. Returns the line, or `None`
    /// if the program terminated without stopping again.
    /// Loops past `Output` events (e.g. condition-error warnings) so callers
    /// that only care about stops are unaffected.
    pub fn wait_stopped(&self) -> Option<i32> {
        loop {
            match self.event_rx.recv() {
                Ok(DebugEvent::Stopped { line, .. }) => return Some(line),
                Ok(DebugEvent::Output { .. }) => {} // ignore async output
                _ => return None,
            }
        }
    }

    /// The live fibers as DAP threads (current + caller chain). Valid while stopped.
    pub fn threads(&self) -> Vec<ThreadInfo> {
        let _ = self.cmd_tx.send(DebugCommand::Threads);
        match self.event_rx.recv() {
            Ok(DebugEvent::Threads(t)) => t,
            _ => Vec::new(),
        }
    }

    /// Request the call stack for the given DAP thread id (1-based; 1 = current fiber).
    /// Populates the per-stop frame table so subsequent `scopes`/`evaluate` calls can
    /// resolve frame ids. Valid while stopped.
    pub fn stack_trace(&self, thread_id: i64) -> Vec<FrameInfo> {
        let _ = self.cmd_tx.send(DebugCommand::StackTrace { thread_id });
        match self.event_rx.recv() {
            Ok(DebugEvent::StackTrace(frames)) => frames,
            _ => Vec::new(),
        }
    }

    /// Scopes available at `frame_id` (a DAP frame id returned by `stack_trace`).
    /// Returns [Locals, Module]. Valid while stopped; requires a preceding `stack_trace`
    /// call this stop to populate the frame table.
    pub fn scopes(&self, frame_id: i64) -> Vec<Scope> {
        let _ = self.cmd_tx.send(DebugCommand::Scopes { frame_id });
        match self.event_rx.recv() {
            Ok(DebugEvent::Scopes(s)) => s,
            _ => Vec::new(),
        }
    }

    /// Variables under the given `var_ref` (obtained from a prior `scopes` call).
    /// Valid while stopped.
    pub fn variables(&self, var_ref: i64) -> Vec<Variable> {
        let _ = self.cmd_tx.send(DebugCommand::Variables { var_ref });
        match self.event_rx.recv() {
            Ok(DebugEvent::Variables(v)) => v,
            _ => Vec::new(),
        }
    }

    /// Evaluate a Wren path expression in the given frame while stopped.
    /// `frame_id` is a DAP frame id returned by a prior `stack_trace` call this stop.
    /// Only path expressions are supported (identifier, field, subscript, this,
    /// literals); operators return an error ("operators not yet supported").
    pub fn evaluate(&self, frame_id: i64, expr: &str) -> Result<EvalOutcome, String> {
        let _ = self.cmd_tx.send(DebugCommand::Evaluate {
            frame_id,
            expr: expr.to_string(),
        });
        match self.event_rx.recv() {
            Ok(DebugEvent::Evaluate(r)) => r,
            _ => Err("debug session ended".to_string()),
        }
    }

    /// Resume execution until the next breakpoint or termination.
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(DebugCommand::Continue);
    }

    /// Resume, stopping at the next line in the current frame (not inside calls).
    pub fn step_over(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOver);
    }

    /// Resume, stopping at the next line executed, including inside a call.
    pub fn step_in(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepIn);
    }

    /// Resume, stopping at the next line after the current frame returns.
    pub fn step_out(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOut);
    }

    /// Rendered description of the error at an exception stop (else `"<no error>"`).
    /// Valid while stopped.
    pub fn exception_info(&self) -> String {
        let _ = self.cmd_tx.send(DebugCommand::ExceptionInfo);
        match self.event_rx.recv() {
            Ok(DebugEvent::ExceptionInfo(s)) => s,
            _ => "<no error>".to_string(),
        }
    }
}
