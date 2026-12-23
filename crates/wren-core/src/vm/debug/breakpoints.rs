//! What the controller can change while the program runs: breakpoints, exception
//! filters, and requests to pause or detach.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::eval::parse_expression;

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
    pub(super) fn hits(self, n: u32) -> bool {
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
pub(super) fn parse_hit_condition(s: &str) -> Option<HitCond> {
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
            condition: Some(parse_expression(expr)),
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
pub(super) struct FnBreakSpec {
    pub(super) matcher: FnMatcher,
    pub(super) condition: Option<Result<wren_syntax::ast::Expr, String>>,
    pub(super) hit_condition: Option<HitCond>,
}

/// How a typed name matches a frame's function signature.
#[derive(Clone)]
pub(super) enum FnMatcher {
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
                        .map(|c| parse_expression(&c)),
                    hit_condition: i.hit_condition.as_deref().and_then(parse_hit_condition),
                }
            })
            .collect();
        *self.0.lock().unwrap() = specs;
    }

    /// Clone the current specs out of the lock (for the hook, per entry).
    pub(super) fn snapshot(&self) -> Vec<FnBreakSpec> {
        self.0.lock().unwrap().clone()
    }
}

/// The method-name part of a function signature: strip a leading `"init "`, then
/// take the prefix up to the first of `(`, `[`, `=`.
pub(super) fn method_name_of(sig: &str) -> &str {
    let s = sig.strip_prefix("init ").unwrap_or(sig);
    match s.find(['(', '[', '=']) {
        Some(i) => &s[..i],
        None => s,
    }
}

impl FnMatcher {
    pub(super) fn matches(&self, sig: &str) -> bool {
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
pub(super) struct ExcFilterState {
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

/// Split a logMessage on `{ ... }` into literal text and parsed expressions.
/// An unparseable `{expr}` becomes a `Text` segment of the raw `{expr}`.
pub(super) fn parse_log_message(msg: &str) -> Vec<LogSeg> {
    let mut segs = Vec::new();
    let mut rest = msg;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            segs.push(LogSeg::Text(rest[..open].to_string()));
        }
        if let Some(close) = rest[open + 1..].find('}') {
            let inner = &rest[open + 1..open + 1 + close];
            match parse_expression(inner) {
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
