//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. On a breakpoint line the trampoline parks the VM thread
//! inside the hook and services commands from a [`DebugSession`] controller
//! over channels until told to resume.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::fmt::Write as _;
use std::os::raw::{c_char, c_int, c_uchar};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::ffi::{self, ObjFiber, WrenVM};
use crate::compiler::types::{DebugClass, DebugLocal};

/// A parsed condition / log message attached to a breakpoint line.
#[derive(Debug, Clone)]
pub struct BreakpointSpec {
    /// Parsed condition (`Ok` = AST, `Err` = parse error message). `None` = unconditional.
    pub(crate) condition: Option<Result<wren_syntax::ast::Expr, String>>,
    /// Parsed log-message segments. `Some` = a logpoint (does not stop).
    pub(crate) log_segments: Option<Vec<LogSeg>>,
    /// Parsed hitCondition. `None` = absent/unparseable (ignored).
    pub(crate) hit_condition: Option<HitCond>,
}

/// A parsed DAP hitCondition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HitCond {
    Eq(u32),
    Ge(u32),
    Gt(u32),
    Lt(u32),
    Mod(u32),
}

impl HitCond {
    /// Whether the (already-incremented) hit count satisfies this condition.
    fn hits(self, n: u32) -> bool {
        match self {
            HitCond::Eq(k) => n == k,
            HitCond::Ge(k) => n >= k,
            HitCond::Gt(k) => n > k,
            HitCond::Lt(k) => n < k,
            HitCond::Mod(k) => k != 0 && n.is_multiple_of(k),
        }
    }
}

/// Parse a DAP hitCondition string. `None` = absent/empty/unparseable/zero.
/// Bare `N` → `Eq(N)`; `>=N`/`>N`/`<N`/`==N`/`%N` map to the obvious variant.
fn parse_hit_condition(s: &str) -> Option<HitCond> {
    let s = s.trim();
    let (ctor, rest): (fn(u32) -> HitCond, &str) = if let Some(r) = s.strip_prefix(">=") {
        (HitCond::Ge, r)
    } else if let Some(r) = s.strip_prefix("==") {
        (HitCond::Eq, r)
    } else if let Some(r) = s.strip_prefix('>') {
        (HitCond::Gt, r)
    } else if let Some(r) = s.strip_prefix('<') {
        (HitCond::Lt, r)
    } else if let Some(r) = s.strip_prefix('%') {
        (HitCond::Mod, r)
    } else {
        (HitCond::Eq, s)
    };
    let n: u32 = rest.trim().parse().ok()?;
    if n == 0 {
        return None;
    }
    Some(ctor(n))
}

#[derive(Debug, Clone)]
pub(crate) enum LogSeg {
    Text(String),
    Expr(wren_syntax::ast::Expr),
}

impl BreakpointSpec {
    /// A plain breakpoint (no condition, not a logpoint).
    pub fn plain() -> Self {
        BreakpointSpec {
            condition: None,
            log_segments: None,
            hit_condition: None,
        }
    }

    /// A conditional breakpoint: parse `expr` and store the result.
    /// Used by tests and the DAP layer (Task 6).
    pub fn with_condition(expr: &str) -> Self {
        BreakpointSpec {
            condition: Some(wren_syntax::parser::parse_expression(expr)),
            log_segments: None,
            hit_condition: None,
        }
    }

    /// A logpoint: parse `message` into literal/expression segments.
    /// On hit, the segments are evaluated and emitted as a single `Output` event;
    /// execution does NOT stop.
    pub fn with_log(message: &str) -> Self {
        BreakpointSpec {
            condition: None,
            log_segments: Some(parse_log_message(message)),
            hit_condition: None,
        }
    }

    /// Attach a parsed hitCondition (chainable). An unparseable string is ignored.
    pub fn with_hit_condition(mut self, s: &str) -> Self {
        self.hit_condition = parse_hit_condition(s);
        self
    }
}

/// A shared, mutable map of breakpoint `(module, line)` pairs to specs. Cloneable: the hook
/// holds one clone (read each line) and a controller (e.g. the DAP reader
/// thread) holds another to update breakpoints at any time.
#[derive(Clone)]
pub struct Breakpoints(Arc<Mutex<HashMap<(String, i32), BreakpointSpec>>>);

impl Breakpoints {
    /// Create a handle seeded with the given lines (each gets a plain spec under "main").
    pub fn new(lines: HashSet<i32>) -> Self {
        Breakpoints(Arc::new(Mutex::new(Self::from_lines(lines))))
    }

    /// Build a plain spec map from bare lines, keyed under the default module "main".
    pub fn from_lines(lines: HashSet<i32>) -> HashMap<(String, i32), BreakpointSpec> {
        lines
            .into_iter()
            .map(|l| (("main".to_string(), l), BreakpointSpec::plain()))
            .collect()
    }

    /// Replace the entire breakpoint map.
    pub fn set(&self, specs: HashMap<(String, i32), BreakpointSpec>) {
        *self.0.lock().unwrap() = specs;
    }

    /// Replace breakpoints for `module` only, leaving other modules intact.
    pub fn set_for_module(&self, module: String, lines: HashMap<i32, BreakpointSpec>) {
        let mut map = self.0.lock().unwrap();
        map.retain(|(m, _), _| m != &module);
        for (line, spec) in lines {
            map.insert((module.clone(), line), spec);
        }
    }

    /// The spec at `(module, line)`, cloned out of the lock. Called by the hook.
    pub(crate) fn spec(&self, module: &str, line: i32) -> Option<BreakpointSpec> {
        self.0
            .lock()
            .unwrap()
            .get(&(module.to_string(), line))
            .cloned()
    }
}

/// The set of active function breakpoints (shared like `Breakpoints`).
#[derive(Clone, Default)]
pub struct FunctionBreakpoints(Arc<Mutex<Vec<FnBreakSpec>>>);

/// One built function breakpoint.
#[derive(Clone)]
struct FnBreakSpec {
    matcher: FnMatcher,
    condition: Option<Result<wren_syntax::ast::Expr, String>>,
    hit_condition: Option<HitCond>,
}

/// How a typed name matches a frame's function signature.
#[derive(Clone)]
enum FnMatcher {
    /// The typed name looked like a full signature (contains `(`/`[`/`=`).
    Exact(String),
    /// A bare method name; match the signature's name part.
    Name(String),
}

/// Raw DAP input for one function breakpoint (parsed inside core).
pub struct FnBreakInput {
    /// The typed function/method name (bare name or full signature).
    pub name: String,
    /// Optional DAP `condition` expression source.
    pub condition: Option<String>,
    /// Optional DAP `hitCondition` expression source.
    pub hit_condition: Option<String>,
}

impl FunctionBreakpoints {
    /// Create an empty handle (no function breakpoints set).
    pub fn new() -> Self {
        Self::default()
    }

    /// Build specs from DAP inputs, parsing name → matcher, condition → AST,
    /// hitCondition → HitCond.
    pub fn set_inputs(&self, inputs: Vec<FnBreakInput>) {
        let specs = inputs
            .into_iter()
            .map(|i| {
                let matcher =
                    if i.name.contains('(') || i.name.contains('[') || i.name.contains('=') {
                        FnMatcher::Exact(i.name)
                    } else {
                        FnMatcher::Name(i.name)
                    };
                FnBreakSpec {
                    matcher,
                    condition: i
                        .condition
                        .filter(|c| !c.is_empty())
                        .map(|c| wren_syntax::parser::parse_expression(&c)),
                    hit_condition: i.hit_condition.as_deref().and_then(parse_hit_condition),
                }
            })
            .collect();
        *self.0.lock().unwrap() = specs;
    }

    /// Clone the current specs out of the lock (for the hook, per entry).
    fn snapshot(&self) -> Vec<FnBreakSpec> {
        self.0.lock().unwrap().clone()
    }
}

/// The method-name part of a function signature: strip a leading `"init "`, then
/// take the prefix up to the first of `(`, `[`, `=`.
fn method_name_of(sig: &str) -> &str {
    let s = sig.strip_prefix("init ").unwrap_or(sig);
    match s.find(['(', '[', '=']) {
        Some(i) => &s[..i],
        None => s,
    }
}

impl FnMatcher {
    fn matches(&self, sig: &str) -> bool {
        match self {
            FnMatcher::Exact(x) => x == sig,
            FnMatcher::Name(x) => method_name_of(sig) == x,
        }
    }
}

/// A cloneable pause handle. The DAP layer calls [`Pause::request`] to make
/// the debugger stop at the very next source line with reason `"pause"`.
/// The hook consumes the flag atomically (swap-to-false) so each request
/// stops exactly once.
#[derive(Clone)]
pub struct Pause(Arc<std::sync::atomic::AtomicBool>);

impl Pause {
    /// Create a new, un-requested pause handle.
    pub fn new() -> Self {
        Pause(Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }
    /// Request a pause (consumed at the next line).
    pub fn request(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Consume a pending pause (returns true and clears the flag if one was pending).
    pub(crate) fn take(&self) -> bool {
        self.0.swap(false, std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for Pause {
    fn default() -> Self {
        Self::new()
    }
}

/// A sticky detach signal. When set, the debug hook stops firing entirely, so
/// the program runs to completion unobserved. Shared like [`Pause`].
#[derive(Clone)]
pub struct Detach(Arc<std::sync::atomic::AtomicBool>);

impl Detach {
    /// Create a new, un-requested detach handle.
    pub fn new() -> Self {
        Detach(Arc::new(std::sync::atomic::AtomicBool::new(false)))
    }
    /// Request detach (sticky — never cleared).
    pub fn request(&self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Whether detach has been requested (a non-consuming load).
    pub(crate) fn taken(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for Detach {
    fn default() -> Self {
        Self::new()
    }
}

/// State of the two DAP exception-breakpoint filters.
#[derive(Clone, Copy, Default)]
struct ExcFilterState {
    all: bool,
    uncaught: bool,
}

/// Shared, cloneable handle to the exception-breakpoint filters. The DAP reader
/// thread calls [`ExceptionFilters::set`]; the VM-thread error hook reads
/// [`ExceptionFilters::snapshot`]. Mirrors [`Pause`].
#[derive(Clone)]
pub struct ExceptionFilters(Arc<Mutex<ExcFilterState>>);

impl ExceptionFilters {
    /// Create a handle with both filters off.
    pub fn new() -> Self {
        ExceptionFilters(Arc::new(Mutex::new(ExcFilterState::default())))
    }
    /// Replace the filter state (DAP `setExceptionBreakpoints`).
    pub fn set(&self, all: bool, uncaught: bool) {
        *self.0.lock().unwrap() = ExcFilterState { all, uncaught };
    }
    /// Read `(all, uncaught)` (error hook, on the VM thread while not parked).
    pub(crate) fn snapshot(&self) -> (bool, bool) {
        let s = *self.0.lock().unwrap();
        (s.all, s.uncaught)
    }
}

impl Default for ExceptionFilters {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static HOOK: RefCell<Option<DebugHook>> = const { RefCell::new(None) };
    static DEBUG_INFO: RefCell<HashMap<usize, Vec<DebugLocal>>> =
        RefCell::new(HashMap::new());
    static CLASS_FIELDS: RefCell<HashMap<String, Vec<String>>> =
        RefCell::new(HashMap::new());
}

/// Register a function's (byte-offset) local debug info, keyed by its C `ObjFn*`.
pub(crate) fn register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>) {
    DEBUG_INFO.with(|d| {
        d.borrow_mut().insert(fn_ptr, locals);
    });
}

/// Register class field-name debug info (keyed by class name).
pub(crate) fn register_class_fields(classes: Vec<DebugClass>) {
    CLASS_FIELDS.with(|c| {
        let mut map = c.borrow_mut();
        for class in classes {
            map.insert(class.name, class.fields);
        }
    });
}

/// Field names for a class, if registered.
#[allow(dead_code)]
pub(crate) fn class_fields(name: &str) -> Option<Vec<String>> {
    CLASS_FIELDS.with(|c| c.borrow().get(name).cloned())
}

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
    /// DAP variablesReference: 0 = leaf, >0 = expandable (filled in Task 4).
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

/// An evaluated value: either a live VM value handle, or a computed primitive.
/// Handles are opaque u64s valid only while the VM is parked at a breakpoint.
enum EvalValue {
    Handle(u64),
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}

/// Internal per-stop ref-table entry. Lives inside `DebugHook.ref_table`.
enum RefTarget {
    Locals { fiber: u64, frame: i32 },
    Module { fiber: u64, frame: i32 },
    Object { value: u64 },
}

/// Local copy of a ref-table target, used to drop the `&mut DebugHook`
/// borrow before calling helpers that read C state (borrow discipline).
enum Target {
    Locals(u64, i32),
    Module(u64, i32),
    Object(u64),
}

#[derive(Clone, Copy)]
enum StepKind {
    Over,
    Into,
    Out,
}

#[derive(Clone, Copy)]
struct StepMode {
    kind: StepKind,
    start_depth: usize,
}

enum DebugCommand {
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

enum DebugEvent {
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

/// VM-thread side of a debug session. Install with [`install`] (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting.
pub struct DebugHook {
    breakpoints: Breakpoints,
    /// Per-frame last-seen line (indexed by call depth − 1).  Keeping this
    /// per-frame prevents the post-return continuation at the call site from
    /// re-firing after a callee has dirtied the single shared last_line.
    last_lines: Vec<i32>,
    /// Call depth observed on the previous hook invocation, used to detect
    /// frame entry so the new slot can be reset.
    last_depth: usize,
    step: Option<StepMode>,
    cmd_rx: Receiver<DebugCommand>,
    event_tx: Sender<DebugEvent>,
    /// Per-stop variablesReference table. Cleared and reset to 1 at the
    /// start of each pause so cached Value handles (valid only while parked)
    /// are never reused across stops.
    ref_table: HashMap<i64, RefTarget>,
    next_ref: i64,
    /// Per-stop enumeration of the current fiber + its caller chain.
    /// Thread id = index + 1 (the current fiber is always id 1). Reset each stop.
    threads: Vec<u64>,
    /// Per-stop map of DAP frameId -> (fiber pointer, frame index). Reset each stop.
    frame_table: HashMap<i64, (u64, i32)>,
    next_frame_id: i64,
    /// Lines for which a condition-error warning has already been emitted.
    /// `insert` returns true only the first time for each line → one warning.
    warned_lines: HashSet<i32>,
    /// Shared pause flag; set by the controller via [`Pause::request`].
    pause: Pause,
    /// Shared exception-breakpoint filters; read by the error hook.
    exc_filters: ExceptionFilters,
    /// The pending error Value handle while stopped at an exception (else None).
    error_value: Option<u64>,
    /// Per-run hit counter (breakpoint line / function name). NOT reset per stop.
    hit_counts: HashMap<HitKey, u32>,
    /// Sticky detach signal; when set the hook returns immediately.
    detach: Detach,
    /// Active function breakpoints (checked on frame entry).
    function_breakpoints: FunctionBreakpoints,
}

impl DebugHook {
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

/// Forwards VM output into a [`DebugSession`]'s event stream as `Output`
/// events. Obtain one from [`DebugHook::output_writer`]. Cloneable so the same
/// session can receive both the VM's `write_fn` stdout and out-of-band errors.
#[derive(Clone)]
pub struct OutputWriter {
    tx: Sender<DebugEvent>,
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

/// Key for the persistent per-run hit counter.
#[derive(Clone, PartialEq, Eq, Hash)]
enum HitKey {
    Line(String, i32),
    Func(String),
}

/// Controller side of a debug session. Lives on the driver thread.
pub struct DebugSession {
    cmd_tx: Sender<DebugCommand>,
    event_rx: Receiver<DebugEvent>,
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
            DebugHook {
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
            },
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

    /// Rendered description of the error at an exception stop (else "<no error>").
    /// Valid while stopped.
    pub fn exception_info(&self) -> String {
        let _ = self.cmd_tx.send(DebugCommand::ExceptionInfo);
        match self.event_rx.recv() {
            Ok(DebugEvent::ExceptionInfo(s)) => s,
            _ => "<no error>".to_string(),
        }
    }
}

/// Service inspection/step commands while parked at a stop. Returns when the
/// controller resumes (Continue / a step / channel close). `depth` is the
/// current call depth, used to seed step modes.
fn serve_commands(vm: *mut WrenVM, hook: &mut DebugHook, depth: usize) {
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

extern "C" fn debug_hook_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber, _ip: *mut c_uchar) {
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
fn function_breakpoint_hit(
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
extern "C" fn debug_error_hook_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber) {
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

/// True iff a debug hook is installed on the current thread. Used to force
/// unoptimized compilation (so ip-range debug info stays valid) and to gate
/// `debug_locals` emission.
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
    // Drop debug-info entries. They are keyed by raw `ObjFn*` pointers that
    // become invalid once this VM is gone; a later VM on the same thread could
    // reuse an address. Clearing on detach prevents stale entries from
    // mislabeling a future session's locals.
    DEBUG_INFO.with(|d| d.borrow_mut().clear());
    CLASS_FIELDS.with(|c| c.borrow_mut().clear());
}

/// Emit a one-time condition-error warning for `line` via the hook's event channel.
/// Uses `warned_lines` to ensure each line emits at most one warning per session.
fn warn_condition_once(hook: &mut DebugHook, line: i32, msg: &str) {
    if hook.warned_lines.insert(line) {
        let text = format!("breakpoint condition error at line {line}: {msg}\n");
        let _ = hook.event_tx.send(DebugEvent::Output {
            text,
            category: "stderr",
        });
    }
}

/// Split a logMessage on `{ ... }` into literal text and parsed expressions.
/// An unparseable `{expr}` becomes a `Text` segment of the raw `{expr}`.
fn parse_log_message(msg: &str) -> Vec<LogSeg> {
    let mut segs = Vec::new();
    let mut rest = msg;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            segs.push(LogSeg::Text(rest[..open].to_string()));
        }
        if let Some(close) = rest[open + 1..].find('}') {
            let inner = &rest[open + 1..open + 1 + close];
            match wren_syntax::parser::parse_expression(inner) {
                Ok(ast) => segs.push(LogSeg::Expr(ast)),
                Err(_) => segs.push(LogSeg::Text(format!("{{{inner}}}"))),
            }
            rest = &rest[open + 1 + close + 1..];
        } else {
            segs.push(LogSeg::Text(rest[open..].to_string()));
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        segs.push(LogSeg::Text(rest.to_string()));
    }
    segs
}

/// Evaluate all segments of a logpoint message and concatenate into a single
/// string ending in `\n`. Expression eval errors render as `<error: msg>`.
fn format_logpoint(vm: *mut WrenVM, fiber: *mut ObjFiber, segs: &[LogSeg]) -> String {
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

// ── Ref-table helpers ──────────────────────────────────────────────────────

/// Reset all per-stop inspection state and enumerate the fiber list.
/// Called at the start of every stop (line hook and error hook).
fn reset_stop_state(hook: &mut DebugHook, fiber: *mut ObjFiber) {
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
fn thread_fiber(hook: &DebugHook, thread_id: i64) -> Option<u64> {
    if thread_id < 1 {
        return None;
    }
    hook.threads.get((thread_id - 1) as usize).copied()
}

/// Allocate a frameId for (fiber, frame) and remember it for this stop.
fn alloc_frame_id(hook: &mut DebugHook, fiber: u64, frame: i32) -> i64 {
    let id = hook.next_frame_id;
    hook.next_frame_id += 1;
    hook.frame_table.insert(id, (fiber, frame));
    id
}

/// Allocate a new variablesReference in the hook's per-stop table.
fn alloc_ref(hook: &mut DebugHook, target: RefTarget) -> i64 {
    let r = hook.next_ref;
    hook.next_ref += 1;
    hook.ref_table.insert(r, target);
    r
}

/// Build the two standard scopes for a frame: Locals and Module.
fn build_scopes(hook: &mut DebugHook, fiber: u64, frame: i32) -> Vec<Scope> {
    vec![
        Scope {
            name: "Locals".into(),
            var_ref: alloc_ref(hook, RefTarget::Locals { fiber, frame }),
        },
        Scope {
            name: "Module".into(),
            var_ref: alloc_ref(hook, RefTarget::Module { fiber, frame }),
        },
    ]
}

/// Look up the ref target (copying the small enum to drop the `hook` borrow),
/// then delegate to the appropriate helper.
fn build_variables(vm: *mut WrenVM, hook: &mut DebugHook, var_ref: i64) -> Vec<Variable> {
    // Copy the target out so the borrow on hook.ref_table ends here.
    let target = match hook.ref_table.get(&var_ref) {
        Some(RefTarget::Locals { fiber, frame }) => Target::Locals(*fiber, *frame),
        Some(RefTarget::Module { fiber, frame }) => Target::Module(*fiber, *frame),
        Some(RefTarget::Object { value }) => Target::Object(*value),
        None => return Vec::new(),
    };
    // hook borrow is now gone — safe to mutate hook via helpers.
    match target {
        Target::Locals(fiber, frame) => locals_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Module(fiber, frame) => module_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Object(value) => object_children(vm, hook, value),
    }
}

/// Decide a value's variablesReference: allocates an `Object` ref when the
/// value is expandable (list/map/instance with children), returns 0 otherwise.
fn value_ref(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> i64 {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    let has_children = match kind {
        1 => (unsafe { ffi::shimDebugListLen(value) }) > 0,
        2 => (unsafe { ffi::shimDebugMapCount(value) }) > 0,
        3 => (unsafe { ffi::shimDebugInstanceFieldCount(value) }) > 0,
        _ => false,
    };
    if has_children {
        alloc_ref(hook, RefTarget::Object { value })
    } else {
        0
    }
}

/// Enumerate the children of an expandable value (list, map, or instance).
///
/// Two-pass: gather `(name, child_value)` pairs from pure C reads first,
/// then allocate refs (mutating `hook`) in a second pass.
fn object_children(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> Vec<Variable> {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    // Pass 1: pure C reads — no hook mutation.
    let mut pairs: Vec<(String, u64)> = Vec::new();
    match kind {
        1 => {
            // List: elements indexed as [0], [1], …
            let n = unsafe { ffi::shimDebugListLen(value) };
            for i in 0..n {
                let cv = unsafe { ffi::shimDebugListAt(value, i) };
                pairs.push((format!("[{i}]"), cv));
            }
        }
        2 => {
            // Map: skip empty/tombstone slots (IS_UNDEFINED key).
            let cap = unsafe { ffi::shimDebugMapCapacity(value) };
            for i in 0..cap {
                if unsafe { ffi::shimDebugMapEntryInUse(value, i) } != 0 {
                    let k = unsafe { ffi::shimDebugMapEntryKey(value, i) };
                    let v = unsafe { ffi::shimDebugMapEntryValue(value, i) };
                    let key_s = cstr(unsafe { ffi::shimDebugRenderValue(vm, k) });
                    pairs.push((key_s, v));
                }
            }
        }
        3 => {
            // Instance: named fields from CLASS_FIELDS registry.
            //
            // The C VM lays out instance fields with INHERITED fields at the
            // LOW indices and the subclass's OWN fields at the HIGH indices
            // (each class's field indices are shifted up by superclass->numFields
            // in wrenBindMethodCode). CLASS_FIELDS only holds the subclass's OWN
            // field names (indexed from 0), so we must offset into names by the
            // count of inherited slots.
            let class = cstr(unsafe { ffi::shimDebugInstanceClassName(vm, value) });
            let names = class_fields(&class).unwrap_or_default();
            let n = unsafe { ffi::shimDebugInstanceFieldCount(value) };
            let inherited = (n as usize).saturating_sub(names.len());
            for i in 0..n {
                let name = if (i as usize) < inherited {
                    format!("field {i}")
                } else {
                    names
                        .get(i as usize - inherited)
                        .cloned()
                        .unwrap_or_else(|| format!("field {i}"))
                };
                let cv = unsafe { ffi::shimDebugInstanceFieldAt(value, i) };
                pairs.push((name, cv));
            }
        }
        _ => {}
    }
    // Pass 2: render + allocate refs (mutates hook).
    pairs
        .into_iter()
        .map(|(name, cv)| {
            let rendered = cstr(unsafe { ffi::shimDebugRenderValue(vm, cv) });
            let child_ref = value_ref(vm, hook, cv);
            Variable {
                name,
                value: rendered,
                var_ref: child_ref,
            }
        })
        .collect()
}

/// Locals in scope at `frame_index` (0 = innermost), rendered as `Variable`s.
/// Two-pass: gather `(name, value_u64)` pairs (pure C reads), then render +
/// allocate refs (may mutate `hook`).
fn locals_of(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
) -> Vec<Variable> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index; // display index → raw C frame index
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return Vec::new();
    }
    let ip = ip as u32;
    // Pass 1: gather (name, value_u64) from pure C reads.
    let pairs: Vec<(String, u64)> = DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let Some(locals) = map.get(&fn_ptr) else {
            return Vec::new();
        };
        locals
            .iter()
            .filter(|l| ip >= l.start && ip < l.end)
            .map(|l| {
                let value = unsafe { ffi::shimDebugSlotValue(fiber, raw, l.slot as c_int) };
                (l.name.clone(), value)
            })
            .collect()
    });
    // Pass 2: render + allocate refs (may mutate hook).
    pairs
        .into_iter()
        .map(|(name, value)| {
            let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
            let var_ref = value_ref(vm, hook, value);
            Variable {
                name,
                value: cstr(s),
                var_ref,
            }
        })
        .collect()
}

/// Module-level variables for the module bound to `frame_index`.
/// Two-pass: gather `(name, value_u64)` pairs (pure C reads), then render +
/// allocate refs (may mutate `hook`).
fn module_of(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
) -> Vec<Variable> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index;
    let n = unsafe { ffi::shimDebugModuleVarCount(fiber, raw) };
    // Pass 1: gather (name, value_u64) from pure C reads.
    let pairs: Vec<(String, u64)> = (0..n)
        .map(|i| {
            let name = unsafe { ffi::shimDebugModuleVarName(fiber, raw, i) };
            let value = unsafe { ffi::shimDebugModuleVarValue(fiber, raw, i) };
            (cstr(name), value)
        })
        .collect();
    // Pass 2: render + allocate refs (may mutate hook).
    pairs
        .into_iter()
        .map(|(name, value)| {
            let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
            let var_ref = value_ref(vm, hook, value);
            Variable {
                name,
                value: cstr(s),
                var_ref,
            }
        })
        .collect()
}

/// Copy a C string pointer into an owned `String`. Returns `""` on null.
fn cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

// ── Expression evaluator ───────────────────────────────────────────────────

/// A primitive value extracted from a Wren value handle (or directly computed).
enum Prim {
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}

/// Extract a primitive from any `EvalValue`. For `Handle` variants the value
/// is inspected via the C shims; non-primitive handles return an error.
/// This must only be called while the VM is parked (handles are valid).
fn to_prim(value: EvalValue) -> Result<Prim, String> {
    match value {
        EvalValue::Num(n) => Ok(Prim::Num(n)),
        EvalValue::Bool(b) => Ok(Prim::Bool(b)),
        EvalValue::Str(s) => Ok(Prim::Str(s)),
        EvalValue::Null => Ok(Prim::Null),
        EvalValue::Handle(h) => unsafe {
            if ffi::shimDebugValueIsNull(h) != 0 {
                Ok(Prim::Null)
            } else if ffi::shimDebugValueIsNum(h) != 0 {
                Ok(Prim::Num(ffi::shimDebugValueAsNum(h)))
            } else if ffi::shimDebugValueIsBool(h) != 0 {
                Ok(Prim::Bool(ffi::shimDebugValueAsBool(h) != 0))
            } else if ffi::shimDebugValueIsString(h) != 0 {
                Ok(Prim::Str(cstr(ffi::shimDebugValueAsCStr(h))))
            } else {
                Err("operand is not a primitive value".to_string())
            }
        },
    }
}

/// Wren truthiness: only `false` and `null` are falsey.
fn truthy(p: &Prim) -> bool {
    !matches!(p, Prim::Bool(false) | Prim::Null)
}

/// Convert a `Prim` back to an `EvalValue`.
fn prim_to_eval(p: Prim) -> EvalValue {
    match p {
        Prim::Num(n) => EvalValue::Num(n),
        Prim::Bool(b) => EvalValue::Bool(b),
        Prim::Str(s) => EvalValue::Str(s),
        Prim::Null => EvalValue::Null,
    }
}

/// Evaluate a binary operation on two primitive operands.
fn eval_binary(op: wren_syntax::ast::BinaryOp, l: Prim, r: Prim) -> Result<EvalValue, String> {
    use wren_syntax::ast::BinaryOp as B;
    match op {
        // Arithmetic — numbers only; Add also concatenates two strings.
        B::Add => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a + b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Str(a + &b)),
            _ => Err("'+' requires two numbers or two strings".to_string()),
        },
        B::Subtract => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a - b)),
            _ => Err("'-' requires two numbers".to_string()),
        },
        B::Multiply => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a * b)),
            _ => Err("'*' requires two numbers".to_string()),
        },
        B::Divide => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a / b)),
            _ => Err("'/' requires two numbers".to_string()),
        },
        B::Modulo => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Num(a % b)),
            _ => Err("'%' requires two numbers".to_string()),
        },
        // Equality — cross-type is always not-equal.
        B::Equal => Ok(EvalValue::Bool(match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => a == b,
            (Prim::Bool(a), Prim::Bool(b)) => a == b,
            (Prim::Str(a), Prim::Str(b)) => a == b,
            (Prim::Null, Prim::Null) => true,
            _ => false,
        })),
        B::NotEqual => Ok(EvalValue::Bool(match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => a != b,
            (Prim::Bool(a), Prim::Bool(b)) => a != b,
            (Prim::Str(a), Prim::Str(b)) => a != b,
            (Prim::Null, Prim::Null) => false,
            _ => true,
        })),
        // Ordered comparisons — numbers and strings only.
        B::LessThan => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a < b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a < b)),
            _ => Err("'<' requires two numbers or two strings".to_string()),
        },
        B::LessEqual => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a <= b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a <= b)),
            _ => Err("'<=' requires two numbers or two strings".to_string()),
        },
        B::GreaterThan => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a > b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a > b)),
            _ => Err("'>' requires two numbers or two strings".to_string()),
        },
        B::GreaterEqual => match (l, r) {
            (Prim::Num(a), Prim::Num(b)) => Ok(EvalValue::Bool(a >= b)),
            (Prim::Str(a), Prim::Str(b)) => Ok(EvalValue::Bool(a >= b)),
            _ => Err("'>=' requires two numbers or two strings".to_string()),
        },
        // Unsupported operators.
        B::BitwiseAnd
        | B::BitwiseOr
        | B::BitwiseXor
        | B::LeftShift
        | B::RightShift
        | B::Range
        | B::RangeInclusive => Err("operator not supported".to_string()),
    }
}

/// Parse `expr`, walk the AST path nodes (no operators), then render.
/// Two-phase: `eval_node` is pure (no hook), `render_eval` mutates hook.
fn eval_expression(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
    expr: &str,
) -> Result<EvalOutcome, String> {
    let ast = wren_syntax::parser::parse_expression(expr)?;
    let value = eval_node(vm, fiber, frame_index, &ast)?;
    Ok(render_eval(vm, hook, value))
}

/// Walk an expression AST node and return an `EvalValue`.
/// Must NOT touch `hook` — all reads go through shims or thread-local tables.
fn eval_node(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    frame_index: i32,
    node: &wren_syntax::ast::Expr,
) -> Result<EvalValue, String> {
    use wren_syntax::ast::{ExprKind as K, UnaryOp};
    match &node.kind {
        K::Number(n) => Ok(EvalValue::Num(*n)),
        K::Bool(b) => Ok(EvalValue::Bool(*b)),
        K::Null => Ok(EvalValue::Null),
        K::String(bytes) => Ok(EvalValue::Str(String::from_utf8_lossy(bytes).into_owned())),
        K::Grouping(inner) => eval_node(vm, fiber, frame_index, inner),
        K::Variable(name) => resolve_variable(vm, fiber, frame_index, name)
            .map(EvalValue::Handle)
            .ok_or_else(|| format!("unknown variable '{name}'")),
        K::This => receiver_handle(fiber, frame_index)
            .map(EvalValue::Handle)
            .ok_or_else(|| "no receiver in this frame".to_string()),
        K::Field(name) => {
            let recv = receiver_handle(fiber, frame_index)
                .ok_or_else(|| "no receiver in this frame".to_string())?;
            find_field(vm, recv, name)
                .map(EvalValue::Handle)
                .ok_or_else(|| format!("no field '{name}'"))
        }
        K::DotCall {
            receiver,
            method,
            args: None,
            block_arg: None,
            ..
        } => {
            let recv = expect_handle(eval_node(vm, fiber, frame_index, receiver)?)?;
            // Property access: look up the instance field `_<method>`.
            let field = format!("_{method}");
            find_field(vm, recv, &field)
                .map(EvalValue::Handle)
                .ok_or_else(|| format!("no field '{method}'"))
        }
        K::DotCall { .. } => Err("method calls are not supported in evaluate".to_string()),
        K::Subscript { receiver, args } if args.len() == 1 => {
            let recv = expect_handle(eval_node(vm, fiber, frame_index, receiver)?)?;
            let index = eval_node(vm, fiber, frame_index, &args[0])?;
            index_value(vm, recv, index)
        }
        K::Unary { op, operand, .. } => {
            let v = to_prim(eval_node(vm, fiber, frame_index, operand)?)?;
            match op {
                UnaryOp::Negate => match v {
                    Prim::Num(n) => Ok(EvalValue::Num(-n)),
                    _ => Err("'-' expects a number".into()),
                },
                UnaryOp::Not => Ok(EvalValue::Bool(!truthy(&v))),
                UnaryOp::BitwiseNot => Err("'~' is not supported".into()),
            }
        }
        K::LogicalAnd { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if !truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(vm, fiber, frame_index, right)
            }
        }
        K::LogicalOr { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if truthy(&l) {
                Ok(prim_to_eval(l))
            } else {
                eval_node(vm, fiber, frame_index, right)
            }
        }
        K::Binary {
            left, op, right, ..
        } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            let r = to_prim(eval_node(vm, fiber, frame_index, right)?)?;
            eval_binary(*op, l, r)
        }
        _ => Err("unsupported expression".to_string()),
    }
}

/// Search in-scope locals at `frame_index`, then module variables, for `name`.
/// Returns the VM value handle (u64) on a match, `None` otherwise.
fn resolve_variable(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    frame_index: i32,
    name: &str,
) -> Option<u64> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return None;
    }
    let raw = count - 1 - frame_index;
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return None;
    }
    let ip = ip as u32;

    // Search locals (in-scope by ip range) first.
    let local_slot: Option<c_int> = DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let locals = map.get(&fn_ptr)?;
        locals
            .iter()
            .find(|l| ip >= l.start && ip < l.end && l.name == name)
            .map(|l| l.slot as c_int)
    });
    if let Some(slot) = local_slot {
        return Some(unsafe { ffi::shimDebugSlotValue(fiber, raw, slot) });
    }

    // Fall back to module variables.
    let n = unsafe { ffi::shimDebugModuleVarCount(fiber, raw) };
    for i in 0..n {
        let var_name = cstr(unsafe { ffi::shimDebugModuleVarName(fiber, raw, i) });
        if var_name == name {
            return Some(unsafe { ffi::shimDebugModuleVarValue(fiber, raw, i) });
        }
    }

    // Also check vm parameter for completeness (not touching hook).
    let _ = vm;
    None
}

/// Return the value handle for slot 0 (the receiver / `this`) of `frame_index`.
fn receiver_handle(fiber: *mut ObjFiber, frame_index: i32) -> Option<u64> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return None;
    }
    let raw = count - 1 - frame_index;
    Some(unsafe { ffi::shimDebugSlotValue(fiber, raw, 0) })
}

/// Look up an instance field by name on `instance_handle`.
///
/// `field_name` may start with `_` or not; it is normalized to the `_`-prefixed
/// form that `class_fields` stores. Applies the `inherited` offset so that
/// inherited fields at low indices are skipped over correctly.
fn find_field(vm: *mut WrenVM, instance_handle: u64, field_name: &str) -> Option<u64> {
    // Must be an instance (kind == 3).
    let kind = unsafe { ffi::shimDebugValueKind(vm, instance_handle) };
    if kind != 3 {
        return None;
    }

    // Normalize: ensure the name has the `_` prefix that CLASS_FIELDS uses.
    let normalized;
    let key: &str = if field_name.starts_with('_') {
        field_name
    } else {
        normalized = format!("_{field_name}");
        &normalized
    };

    let class = cstr(unsafe { ffi::shimDebugInstanceClassName(vm, instance_handle) });
    let names = class_fields(&class)?;
    let n = unsafe { ffi::shimDebugInstanceFieldCount(instance_handle) };
    let inherited = (n as usize).saturating_sub(names.len());

    for i in 0..n {
        if (i as usize) < inherited {
            // Inherited slot — not in our name table, skip.
            continue;
        }
        let registered = names.get(i as usize - inherited).map(String::as_str);
        if registered == Some(key) {
            return Some(unsafe { ffi::shimDebugInstanceFieldAt(instance_handle, i) });
        }
    }
    None
}

/// Index into a list or map value, returning the element as an `EvalValue::Handle`.
fn index_value(vm: *mut WrenVM, recv: u64, index: EvalValue) -> Result<EvalValue, String> {
    let kind = unsafe { ffi::shimDebugValueKind(vm, recv) };
    match kind {
        1 => {
            // List: index must be numeric.
            let idx = match index {
                EvalValue::Num(n) => n as i32,
                _ => return Err("list index must be a number".to_string()),
            };
            let len = unsafe { ffi::shimDebugListLen(recv) };
            if idx < 0 || idx >= len {
                return Err(format!("index {idx} out of bounds (length {len})"));
            }
            Ok(EvalValue::Handle(unsafe {
                ffi::shimDebugListAt(recv, idx)
            }))
        }
        2 => {
            // Map: compare rendered key to the rendered index value.
            let index_rendered = render_index_key(vm, &index);
            let cap = unsafe { ffi::shimDebugMapCapacity(recv) };
            for i in 0..cap {
                if unsafe { ffi::shimDebugMapEntryInUse(recv, i) } != 0 {
                    let k = unsafe { ffi::shimDebugMapEntryKey(recv, i) };
                    let key_s = cstr(unsafe { ffi::shimDebugRenderValue(vm, k) });
                    if key_s == index_rendered {
                        return Ok(EvalValue::Handle(unsafe {
                            ffi::shimDebugMapEntryValue(recv, i)
                        }));
                    }
                }
            }
            Err("key not found in map".to_string())
        }
        _ => Err("subscript requires a list or map".to_string()),
    }
}

/// Render an `EvalValue` as a string suitable for map-key comparison.
fn render_index_key(vm: *mut WrenVM, v: &EvalValue) -> String {
    match v {
        EvalValue::Num(n) => format_wren_num(*n),
        EvalValue::Str(s) => format!("\"{s}\""),
        EvalValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        EvalValue::Null => "null".to_string(),
        EvalValue::Handle(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, *h) }),
    }
}

/// Format a Wren number, approximating `%.14g` (removes trailing zeros, no decimal
/// point for integers in the safe range).
fn format_wren_num(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1.0e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Unwrap a `Handle` from an `EvalValue`, or error if it is a primitive.
fn expect_handle(v: EvalValue) -> Result<u64, String> {
    match v {
        EvalValue::Handle(h) => Ok(h),
        _ => Err("expected an object, got a primitive value".to_string()),
    }
}

/// Render an `EvalValue` as a plain string (no hook, no var_ref allocation).
/// Used by logpoint formatting and as the string half of `render_eval`.
fn eval_value_to_string(vm: *mut WrenVM, value: &EvalValue) -> String {
    match value {
        EvalValue::Handle(h) => cstr(unsafe { ffi::shimDebugRenderValue(vm, *h) }),
        EvalValue::Num(n) => format_wren_num(*n),
        EvalValue::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        EvalValue::Str(s) => format!("\"{s}\""),
        EvalValue::Null => "null".to_string(),
    }
}

/// Render an `EvalValue` into an `EvalOutcome`.
/// For handles: renders via `shimDebugRenderValue` and allocates a var_ref if
/// the value is expandable (list/map/instance).
/// For primitives: formats as a string, var_ref = 0.
/// Only this function touches `hook` (borrow discipline).
fn render_eval(vm: *mut WrenVM, hook: &mut DebugHook, value: EvalValue) -> EvalOutcome {
    match value {
        EvalValue::Handle(h) => {
            let result = eval_value_to_string(vm, &EvalValue::Handle(h));
            let vr = value_ref(vm, hook, h);
            EvalOutcome {
                result,
                var_ref: vr,
            }
        }
        other => EvalOutcome {
            result: eval_value_to_string(vm, &other),
            var_ref: 0,
        },
    }
}

/// Snapshot all frames of `fiber`, top frame first. Must run on the VM thread.
fn collect_frames(fiber: *mut ObjFiber) -> Vec<FrameInfo> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    (0..count)
        .rev()
        .map(|i| {
            let line = unsafe { ffi::shimDebugFrameLine(fiber, i) };
            let name_ptr = unsafe { ffi::shimDebugFrameName(fiber, i) };
            let name = if name_ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, i) });
            FrameInfo {
                name,
                line,
                module,
                id: 0,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        Breakpoints, DebugSession, DebugStop, Detach, ExceptionFilters, FnBreakInput,
        FunctionBreakpoints, Pause,
    };
    use crate::vm::CWrenVm;
    use std::collections::HashSet;

    #[test]
    fn function_breakpoint_stops_on_entry() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // `greet(_)` is a method on Speaker; the breakpoint on `greet` stops on entry.
        let src = "class Speaker {\n  greet(name) {\n    System.print(name)\n  }\n  construct new() {}\n}\nvar s = Speaker.new()\ns.greet(\"hi\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let fbps = FunctionBreakpoints::new();
        fbps.set_inputs(vec![FnBreakInput {
            name: "greet".to_string(),
            condition: None,
            hit_condition: None,
        }]);
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            ExceptionFilters::new(),
            Detach::new(),
            fbps.clone(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        // Stops on entry to greet — inside the method body (line 3).
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        assert!(
            frames[0].name.starts_with("greet"),
            "top frame is greet; got {:?}",
            frames[0].name
        );
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn method_name_of_strips_signature() {
        // The name part used for lenient matching: strip `init ` + the arg suffix.
        use super::method_name_of;
        assert_eq!(method_name_of("greet(_)"), "greet");
        assert_eq!(method_name_of("greet(_,_)"), "greet");
        assert_eq!(method_name_of("init new(_)"), "new");
        assert_eq!(method_name_of("x=(_)"), "x");
        assert_eq!(method_name_of("x"), "x");
    }

    #[test]
    fn detach_makes_the_hook_stop_firing() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\nvar c = 3\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let detach = Detach::new();
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            ExceptionFilters::new(),
            detach.clone(),
            FunctionBreakpoints::new(),
        );
        // Request detach up front: the breakpoint must NOT stop; the program runs through.
        detach.request();
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "a detached hook must not stop");
        assert!(handle.join().unwrap());
    }

    #[test]
    fn exception_filters_snapshot_roundtrip() {
        let f = ExceptionFilters::new();
        assert_eq!(f.snapshot(), (false, false));
        f.set(true, false);
        assert_eq!(f.snapshot(), (true, false));
        let g = f.clone(); // shares the same state
        g.set(false, true);
        assert_eq!(f.snapshot(), (false, true));
    }

    #[test]
    fn pauses_and_resumes_at_breakpoint() {
        let (session, hook) = DebugSession::new(HashSet::from([2]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(2));
        session.resume();
        assert!(
            handle.join().unwrap(),
            "interpret should succeed after resume"
        );
    }

    #[test]
    fn optimizer_is_skipped_while_a_debugger_is_attached() {
        use crate::compiler::optimize::optimize;
        use crate::compiler::Instruction;
        use std::collections::HashSet;
        use wren_syntax::Span;

        let intern = |_: &str| 0u32;
        // Instructions after `Return` are unreachable; DCE removes them.
        let make = || {
            (
                vec![
                    Instruction::Null,
                    Instruction::Return,
                    Instruction::Null,
                    Instruction::Pop,
                ],
                Vec::new(),
                vec![Span::point(0); 4],
            )
        };

        // No debugger attached: the optimizer runs and shrinks the stream.
        assert!(!super::is_attached());
        let (mut b, mut c, mut s) = make();
        optimize(&mut b, &mut c, &mut s, &intern);
        assert!(
            b.len() < 4,
            "optimizer should run when no debugger is attached"
        );

        // Debugger attached: the optimizer is a no-op.
        let (_session, hook) = DebugSession::new(HashSet::new());
        super::install(hook);
        assert!(super::is_attached());
        let (mut b2, mut c2, mut s2) = make();
        optimize(&mut b2, &mut c2, &mut s2, &intern);
        assert_eq!(b2.len(), 4, "optimizer must be skipped while attached");
        super::uninstall();
    }

    #[test]
    fn step_over_does_not_descend_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint at line 6 (Foo.bar() call). Step over should land on line 7,
        // NOT inside bar() (lines 2-3).
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
System.print(\"after\")
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_over();
        assert_eq!(
            session.wait_stopped(),
            Some(7),
            "step over should reach line 7"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn step_in_descends_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_in();
        assert_eq!(
            session.wait_stopped(),
            Some(3),
            "step in should reach bar() body"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn step_out_returns_to_caller() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint inside Foo.bar() body (line 3). step_out must execute
        // until the call depth drops below start_depth and then stop at the
        // next line in the caller frame — line 7 (System.print("after")).
        //
        // Line map (1-indexed, unoptimised):
        //   1  class Foo {
        //   2    static bar() {
        //   3      var x = 1
        //   4    }
        //   5  }
        //   6  Foo.bar()
        //   7  System.print("after")
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
System.print(\"after\")
";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3), "should break inside bar()");
        session.step_out();
        assert_eq!(
            session.wait_stopped(),
            Some(7),
            "step_out should return to caller at line 7"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn locals_are_scoped_to_the_current_block() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Two sibling blocks. Breakpoint at line 3 (inside the first block):
        // `a` is in scope, `b` (second block) is not.
        let src = "\
{
  var a = 10
  System.print(a)
}
{
  var b = 20
  System.print(b)
}
";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let scopes = session.scopes(top);
        let locals_ref = scopes[0].var_ref;
        let locals = session.variables(locals_ref);
        let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"a"), "expected `a` in scope, got {names:?}");
        assert!(
            !names.contains(&"b"),
            "`b` must not be in scope, got {names:?}"
        );
        let a = locals.iter().find(|l| l.name == "a").unwrap();
        assert_eq!(a.value, "10");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn dynamic_breakpoint_added_after_session_creation_is_honored() {
        use super::Breakpoints;
        use crate::vm::CWrenVm;
        use std::collections::HashSet;

        // Start with NO breakpoints; add line 2 via the shared handle before running.
        let bps = Breakpoints::new(HashSet::new());
        let (session, hook) = DebugSession::new_with_breakpoints(bps.clone());
        bps.set(Breakpoints::from_lines(HashSet::from([2])));

        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(
            session.wait_stopped(),
            Some(2),
            "shared handle update must be seen by the hook"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn stack_trace_includes_caller_and_callee() {
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        // Line 3 (`var x = 1`) is inside Foo.bar().
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", src);
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        assert!(frames.len() >= 2, "expected >=2 frames, got {frames:?}");
        assert_eq!(
            frames[0].line, 3,
            "top frame should be at the breakpoint line"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn expands_list_map_and_instance() {
        use std::collections::HashSet;
        // Line map (1-indexed):
        //  1  class Point {
        //  2    construct new(x, y) {
        //  3      _x = x
        //  4      _y = y
        //  5    }
        //  6  }
        //  7  {
        //  8    var list = [10, 20]
        //  9    var p = Point.new(1, 2)
        // 10    System.print(list)
        // 11  }
        let src = "\
class Point {
  construct new(x, y) {
    _x = x
    _y = y
  }
}
{
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(list)
}
";
        // Breakpoint at the System.print line (line 10), list+p in scope.
        let (session, hook) = DebugSession::new(HashSet::from([10]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(10));
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let locals = session.variables(session.scopes(top)[0].var_ref);

        let list = locals
            .iter()
            .find(|v| v.name == "list")
            .expect("list local");
        assert!(list.var_ref > 0, "list should be expandable");
        let elems = session.variables(list.var_ref);
        assert_eq!(
            elems.iter().map(|e| e.value.as_str()).collect::<Vec<_>>(),
            vec!["10", "20"]
        );

        let p = locals.iter().find(|v| v.name == "p").expect("p local");
        assert!(p.var_ref > 0, "instance should be expandable");
        let fields = session.variables(p.var_ref);
        assert!(
            fields.iter().any(|f| f.name == "_x" && f.value == "1"),
            "fields: {fields:?}"
        );
        assert!(
            fields.iter().any(|f| f.name == "_y" && f.value == "2"),
            "fields: {fields:?}"
        );

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn instance_fields_correctly_labeled_with_inherited_fields() {
        use std::collections::HashSet;
        // Animal has 1 field (_name, index 0).
        // Dog inherits Animal and adds _breed (index 1).
        // The C VM lays out Dog fields as: [0]=_name (inherited), [1]=_breed (own).
        // CLASS_FIELDS["Dog"] = ["_breed"] (own fields only, indexed from 0).
        // Before the fix: names.get(0)=>"_breed" paired with fields[0]=_name value,
        //                 names.get(1)=>None => "field 1" paired with fields[1]=_breed value.
        // After the fix:  inherited=2-1=1, so fields[0] => "field 0",
        //                 fields[1] => names[0] = "_breed".
        //
        // Line map (1-indexed):
        //  1  class Animal {
        //  2    construct new(name) {
        //  3      _name = name
        //  4    }
        //  5  }
        //  6  class Dog is Animal {
        //  7    construct new(name, breed) {
        //  8      super(name)
        //  9      _breed = breed
        // 10    }
        // 11  }
        // 12  {
        // 13    var d = Dog.new("Rex", "Lab")
        // 14    System.print(d)
        // 15  }
        let src = "\
class Animal {
  construct new(name) {
    _name = name
  }
}
class Dog is Animal {
  construct new(name, breed) {
    super(name)
    _breed = breed
  }
}
{
  var d = Dog.new(\"Rex\", \"Lab\")
  System.print(d)
}
";
        // Breakpoint at System.print(d) line (line 14), d in scope.
        let (session, hook) = DebugSession::new(HashSet::from([14]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(14));
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let locals = session.variables(session.scopes(top)[0].var_ref);

        let d = locals.iter().find(|v| v.name == "d").expect("d local");
        assert!(d.var_ref > 0, "Dog instance should be expandable");
        let fields = session.variables(d.var_ref);

        // After the fix: own field _breed must be labelled "_breed" with value "Lab".
        assert!(
            fields
                .iter()
                .any(|f| f.name == "_breed" && f.value == "\"Lab\""),
            "own field _breed must be labelled correctly; fields: {fields:?}"
        );

        // After the fix: the inherited slot (index 0) must NOT be labelled "_breed"
        // (pre-fix it would be mislabelled as "_breed" with value "\"Rex\"").
        assert!(
            !fields
                .iter()
                .any(|f| f.name == "_breed" && f.value == "\"Rex\""),
            "inherited slot must not be mislabelled as _breed; fields: {fields:?}"
        );

        // The inherited slot should be shown with the generic "field 0" label.
        assert!(
            fields.iter().any(|f| f.name == "field 0"),
            "inherited slot should be labelled 'field 0'; fields: {fields:?}"
        );

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn evaluate_paths_locals_fields_and_index() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Line map (1-indexed):
        //  1  class Point {
        //  2    construct new(x, y) {
        //  3      _x = x
        //  4      _y = y
        //  5    }
        //  6  }
        //  7  {
        //  8    var n = 41
        //  9    var list = [10, 20]
        // 10    var p = Point.new(1, 2)
        // 11    System.print(n)       ← breakpoint here
        // 12  }
        let src = "\
class Point {
  construct new(x, y) {
    _x = x
    _y = y
  }
}
{
  var n = 41
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(n)
}
";
        // Breakpoint at System.print(n) line 11 (n, list, p in scope).
        let (session, hook) = DebugSession::new(HashSet::from([11]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(11));
        let frames = session.stack_trace(1);
        let top = frames[0].id;

        assert_eq!(session.evaluate(top, "n").unwrap().result, "41");
        assert_eq!(session.evaluate(top, "list[0]").unwrap().result, "10");
        assert_eq!(session.evaluate(top, "p.x").unwrap().result, "1"); // field _x
        assert!(session.evaluate(top, "list").unwrap().var_ref > 0); // expandable
        assert!(session.evaluate(top, "nope").is_err()); // unknown ident

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn scopes_list_locals_and_module() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Module var `g`, a block with local `a`; breakpoint inside the block.
        let src = "var g = 7\n{\n  var a = 1\n  System.print(a)\n}\n";
        let (session, hook) = DebugSession::new(HashSet::from([4]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(4));
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let scopes = session.scopes(top);
        let names: Vec<&str> = scopes.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Locals", "Module"]);

        let locals_ref = scopes[0].var_ref;
        let locals = session.variables(locals_ref);
        assert!(locals.iter().any(|v| v.name == "a" && v.value == "1"));

        let module_ref = scopes[1].var_ref;
        let module = session.variables(module_ref);
        assert!(module.iter().any(|v| v.name == "g" && v.value == "7"));

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn evaluate_null_comparison_via_handle() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // A local holding `null` resolves to a NULL_VAL handle. Before Fix 1,
        // `to_prim` would error because IsNum/IsBool/IsString all return 0 for
        // null handles. After adding `shimDebugValueIsNull` as the first check,
        // the handle correctly extracts as `Prim::Null` and the equality
        // comparisons work.
        //
        // Line map (1-indexed):
        //  1  {
        //  2    var z = null
        //  3    System.print(z)   ← breakpoint
        //  4  }
        let src = "{\n  var z = null\n  System.print(z)\n}\n";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        let top = frames[0].id;

        assert_eq!(
            session.evaluate(top, "z == null").unwrap().result,
            "true",
            "null handle == null literal must evaluate to true"
        );
        assert_eq!(
            session.evaluate(top, "z != null").unwrap().result,
            "false",
            "null handle != null literal must evaluate to false"
        );

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn evaluate_subclass_own_field_via_inheritance_offset() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Dog inherits Animal (1 inherited field _name), and adds own field _breed.
        // The C VM lays out Dog fields as: [0]=_name (inherited), [1]=_breed (own).
        // `d.breed` resolves via find_field which applies the inheritance offset so
        // that CLASS_FIELDS["Dog"]=["_breed"] correctly maps to fields[1].
        //
        // Line map (1-indexed):
        //  1  class Animal {
        //  2    construct new(name) {
        //  3      _name = name
        //  4    }
        //  5  }
        //  6  class Dog is Animal {
        //  7    construct new(name, breed) {
        //  8      super(name)
        //  9      _breed = breed
        // 10    }
        // 11  }
        // 12  {
        // 13    var d = Dog.new("Rex", "Lab")
        // 14    System.print(d)   ← breakpoint
        // 15  }
        let src = "\
class Animal {
  construct new(name) {
    _name = name
  }
}
class Dog is Animal {
  construct new(name, breed) {
    super(name)
    _breed = breed
  }
}
{
  var d = Dog.new(\"Rex\", \"Lab\")
  System.print(d)
}
";
        let (session, hook) = DebugSession::new(HashSet::from([14]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(14));
        let frames = session.stack_trace(1);
        let top = frames[0].id;

        let outcome = session.evaluate(top, "d.breed").unwrap();
        assert_eq!(
            outcome.result, "\"Lab\"",
            "d.breed must return the own field _breed value"
        );

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn evaluate_map_string_key_subscript() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Map subscript via evaluate: `m["k"]` where m = {"k": 7}.
        // Proves the map-key path in index_value: the rendered key "\"k\""
        // matches the rendered map entry key and returns the value 7.
        //
        // Line map (1-indexed):
        //  1  {
        //  2    var m = {"k": 7}
        //  3    System.print(m)   ← breakpoint
        //  4  }
        let src = "{\n  var m = {\"k\": 7}\n  System.print(m)\n}\n";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        let top = frames[0].id;

        assert_eq!(
            session.evaluate(top, "m[\"k\"]").unwrap().result,
            "7",
            "map subscript with string key must return the value"
        );

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn plain_breakpoint_still_stops_with_reason() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let (session, hook) = DebugSession::new(HashSet::from([2]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(2));
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn conditional_breakpoint_stops_only_when_true() {
        use super::{BreakpointSpec, Breakpoints};
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // Loop body line 2; condition `i == 2` should stop only when i==2.
        let src = "for (i in 0..4) {\n  System.print(i)\n}\n";
        // Build a spec map with a condition on line 2.
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(
            ("main".to_string(), 2),
            BreakpointSpec::with_condition("i == 2"),
        );
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // First (and only) stop is the i==2 iteration.
        assert_eq!(session.wait_stopped(), Some(2));
        // Confirm the value of i is 2 there.
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let s = session.scopes(top);
        let vars = session.variables(s[0].var_ref);
        assert!(vars.iter().any(|v| v.name == "i" && v.value == "2"));
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn evaluate_operators() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
{
  var n = 41
  var s = \"hi\"
  var flag = false
  System.print(n)
}
";
        let (session, hook) = DebugSession::new(HashSet::from([5]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(5));
        let frames = session.stack_trace(1);
        let top = frames[0].id;

        assert_eq!(session.evaluate(top, "n + 1").unwrap().result, "42");
        assert_eq!(session.evaluate(top, "n > 5").unwrap().result, "true");
        assert_eq!(session.evaluate(top, "n == 41").unwrap().result, "true");
        assert_eq!(session.evaluate(top, "!flag").unwrap().result, "true");
        assert_eq!(session.evaluate(top, "s == \"hi\"").unwrap().result, "true");
        assert!(session.evaluate(top, "n + s").is_err()); // type mismatch

        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn logpoint_emits_output_and_does_not_stop() {
        use super::{BreakpointSpec, Breakpoints, DebugStop};
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "for (i in 0..2) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(
            ("main".to_string(), 2),
            BreakpointSpec::with_log("i is {i}"),
        );
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        let mut logs: Vec<String> = Vec::new();
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Output { text, .. } => logs.push(text),
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "logpoint must not stop");
        assert!(logs.iter().any(|l| l.contains("i is 0")));
        assert!(logs.iter().any(|l| l.contains("i is 1")));
        assert!(handle.join().unwrap());
    }

    #[test]
    fn broken_condition_warns_once_and_does_not_stop() {
        use super::{BreakpointSpec, Breakpoints, DebugStop};
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "for (i in 0..3) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(
            ("main".to_string(), 2),
            BreakpointSpec::with_condition("nope > 0"),
        ); // unknown var
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // Pump events: expect exactly one Output (the warning), then Terminated; never Stopped.
        let mut warnings = 0;
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Output { text, .. } => {
                    if text.contains("condition") {
                        warnings += 1;
                    }
                }
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "broken condition must not stop");
        assert_eq!(warnings, 1, "must warn exactly once");
        assert!(handle.join().unwrap());
    }

    #[test]
    fn uncaught_error_stops_with_exception_reason_when_all_filter_set() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // List subscript out of bounds is a deterministic runtime error.
        let src = "var a = [1, 2, 3]\na[10]\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(true, false); // `all`
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            filters.clone(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // The first event is an exception stop.
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        // The error is inspectable: a non-empty stack and a rendered error message.
        assert!(!session.stack_trace(1).is_empty());
        let info = session.exception_info();
        assert!(info.contains("bounds"), "error message was: {info}");
        // Resume → the uncaught error terminates the program.
        session.resume();
        assert!(
            !handle.join().unwrap(),
            "uncaught error should fail interpret"
        );
    }

    #[test]
    fn pause_stops_at_next_line() {
        use super::{Breakpoints, DebugStop, Pause};
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let bps = Breakpoints::new(HashSet::new());
        let pause = Pause::new();
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            pause.clone(),
            ExceptionFilters::new(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        // Request a pause up front; the first line should stop with reason "pause".
        pause.request();
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            r.is_ok()
        });
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "pause"),
            other => panic!("expected pause stop, got {other:?}"),
        }
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn caught_error_does_not_stop_under_uncaught_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // The subscript error is caught by Fiber.try; the program then completes.
        let src =
            "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(false, true); // uncaught only
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            filters.clone(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        // No stop — the caught error is filtered out; program runs to completion.
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "caught error must not stop under uncaught filter");
        assert!(
            handle.join().unwrap(),
            "caught error: program should succeed"
        );
    }

    #[test]
    fn caught_error_stops_under_all_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src =
            "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(true, false); // all
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            filters.clone(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        session.resume();
        // Drain to termination; the caught error means the program still succeeds.
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => session.resume(),
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert!(handle.join().unwrap());
    }

    #[test]
    fn uncaught_error_stops_under_uncaught_filter() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "var a = [1, 2, 3]\na[10]\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new();
        filters.set(false, true); // uncaught only
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            filters.clone(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        match session.wait_event() {
            DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
            other => panic!("expected exception stop, got {other:?}"),
        }
        session.resume();
        assert!(!handle.join().unwrap());
    }

    #[test]
    fn both_filters_off_never_stops_on_uncaught_error() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // An uncaught runtime error with both exception filters off must NOT stop —
        // the debugger is behaviorally transparent to errors when disabled.
        let src = "var a = [1, 2, 3]\na[10]\n";
        let bps = Breakpoints::new(HashSet::new());
        let filters = ExceptionFilters::new(); // both off (default)
        let (session, hook) = DebugSession::new_with_handles(
            bps,
            Pause::new(),
            filters.clone(),
            Detach::new(),
            FunctionBreakpoints::new(),
        );
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "filters off must never stop on an error");
        assert!(
            !handle.join().unwrap(),
            "the uncaught error still terminates the program"
        );
    }

    #[test]
    fn frame_info_carries_module_name() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "var a = 1\nvar b = 2\nvar c = 3\n";
        let bps = Breakpoints::new(HashSet::from([2]));
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let frames = session.stack_trace(1);
        assert!(!frames.is_empty());
        assert_eq!(
            frames[0].module, "main",
            "top frame module should be the program module"
        );
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn breakpoint_in_imported_module_stops_there() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::HashMap;
        // main imports lib; lib's module body runs during import. A breakpoint
        // keyed to module "lib" line 2 must fire inside lib.
        let lib_src = "System.print(\"in lib\")\nvar z = 1 + 1\n";
        let main_src = "import \"lib\"\nSystem.print(\"in main\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("lib".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::with_modules(
                |_| {},
                |_importer: &str, name: &str| Some(name.to_string()),
                move |name: &str| {
                    if name == "lib" {
                        Some("System.print(\"in lib\")\nvar z = 1 + 1\n".to_string())
                    } else {
                        None
                    }
                },
            );
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", main_src);
            vm.detach_debugger();
            let _ = lib_src; // keep the reference local for clarity
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let frames = session.stack_trace(1);
        assert_eq!(frames[0].module, "lib", "should be stopped inside lib");
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn set_for_module_replaces_only_that_module() {
        use super::BreakpointSpec;
        use std::collections::HashMap;
        let bps = Breakpoints::new(HashSet::new());
        let mut a: HashMap<i32, BreakpointSpec> = HashMap::new();
        a.insert(10, BreakpointSpec::plain());
        bps.set_for_module("a".to_string(), a);
        let mut b: HashMap<i32, BreakpointSpec> = HashMap::new();
        b.insert(20, BreakpointSpec::plain());
        bps.set_for_module("b".to_string(), b);
        // Replacing "a" must not touch "b".
        let mut a2: HashMap<i32, BreakpointSpec> = HashMap::new();
        a2.insert(11, BreakpointSpec::plain());
        bps.set_for_module("a".to_string(), a2);
        assert!(bps.spec("a", 11).is_some());
        assert!(bps.spec("a", 10).is_none(), "old 'a' line removed");
        assert!(bps.spec("b", 20).is_some(), "'b' untouched");
    }

    #[test]
    fn threads_lists_current_and_caller_fibers() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // worker.call() runs the worker fiber with main as its caller; the
        // breakpoint on line 3 stops inside the worker.
        let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let threads = session.threads();
        assert_eq!(
            threads.len(),
            2,
            "current worker (id 1) + caller main (id 2)"
        );
        assert_eq!(threads[0].id, 1);
        assert_eq!(threads[1].id, 2);
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn threads_single_fiber_returns_one() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let threads = session.threads();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id, 1);
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn scopes_still_read_current_fiber_locals() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var a = 1\nvar b = 2\nSystem.print(a)\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        let top = frames[0].id;
        let scopes = session.scopes(top);
        let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
        let vars = session.variables(module_ref);
        assert!(vars.iter().any(|v| v.name == "a"));
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn caller_fiber_stack_and_locals_are_inspectable() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 3), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(3));
        // Thread 1 = worker (current), thread 2 = main (caller).
        let worker_frames = session.stack_trace(1);
        assert!(!worker_frames.is_empty());
        let main_frames = session.stack_trace(2);
        assert!(!main_frames.is_empty(), "caller fiber must have frames");
        // The caller (main) is suspended at the `worker.call()` line (5).
        assert_eq!(main_frames[0].line, 5);
        // Inspect the caller's Module scope — it holds `worker`.
        let main_top = main_frames[0].id;
        let scopes = session.scopes(main_top);
        let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
        let vars = session.variables(module_ref);
        assert!(
            vars.iter().any(|v| v.name == "worker"),
            "caller's module var visible"
        );
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn hit_condition_eq_stops_only_on_nth() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // Loop body line 2; hitCondition "3" stops only on the 3rd iteration.
        let src = "for (i in 0..5) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(
            ("main".to_string(), 2),
            BreakpointSpec::plain().with_hit_condition("3"),
        );
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        // Stops once, on the 3rd hit; read `i` to confirm it is 2 (0-based third).
        assert_eq!(session.wait_stopped(), Some(2));
        let top = session.stack_trace(1)[0].id;
        let scopes = session.scopes(top);
        let locals = scopes.iter().find(|s| s.name == "Locals").unwrap().var_ref;
        let vars = session.variables(locals);
        assert!(
            vars.iter().any(|v| v.name == "i" && v.value == "2"),
            "3rd hit → i==2; got {vars:?}"
        );
        // No second stop: resume drains to completion.
        session.resume();
        let mut extra = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => {
                    extra += 1;
                    session.resume();
                }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(extra, 0, "hitCondition Eq(3) must stop exactly once");
        handle.join().unwrap();
    }

    #[test]
    fn hit_condition_mod_stops_every_nth() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // `0..5` is an inclusive Wren range → 6 iterations (i = 0..=5).
        let src = "for (i in 0..5) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(
            ("main".to_string(), 2),
            BreakpointSpec::plain().with_hit_condition("%2"),
        );
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => {
                    stops += 1;
                    session.resume();
                }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        // 6 iterations, every 2nd hit → stops on hits 2,4,6 = 3 stops.
        assert_eq!(stops, 3, "hitCondition %2 over 6 hits → 3 stops");
        handle.join().unwrap();
    }
}
