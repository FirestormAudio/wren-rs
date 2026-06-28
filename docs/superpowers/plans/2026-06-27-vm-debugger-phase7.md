# VM Debugger — Phase 7 Implementation Plan (conditional bp, logpoints, pause)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Conditional breakpoints (break only when an expression is true), logpoints (log on hit without stopping), and pause (interrupt a running program), surfaced over DAP.

**Architecture:** `Breakpoints` becomes a `line → BreakpointSpec` map (condition/log parsed once, cached AST). The hook's stop-decision evaluates conditions inline via the Phase 6 `eval_node` (pure), formats logpoint messages, and checks a shared pause flag. Logpoint/condition-warning text flows as a new `DebugEvent::Output` through a generalized controller event pump (`wait_event`), which the `wren-dap` driver loops on; stops carry a `reason`.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), the Phase 6 evaluator + `wren-syntax` AST, `Arc<Mutex>`/`AtomicBool`, serde_json.

## Global Constraints

- All debug code behind the `debug` feature; condition/logpoint evaluation runs in the parked hook on the VM thread via Phase 6's pure `eval_node` (no VM re-entry, no `Value` deref in Rust).
- Conditions and log messages are parsed ONCE at `setBreakpoints` time (cached `Expr`); hot lines never re-parse; evaluation happens only on breakpoint lines.
- Condition error (parse or eval) → don't break, warn once (a one-time `output`/stderr per line).
- `DebugSession::new(HashSet<i32>)` is preserved so Phase 1–6 tests compile unchanged.
- Stops carry `reason: &'static str` (`breakpoint`/`step`/`pause`), default `breakpoint`.
- No new dependencies.

---

## File Structure

- `crates/wren-core/src/vm/debug.rs` — `BreakpointSpec`/`LogSeg`; `Breakpoints` map; `DebugEvent::Output` + `Stopped{reason}`; `DebugStop` + `wait_event`; hook stop-decision rework; `Pause`; `eval_value_to_string`.
- `crates/wren-core/src/vm/mod.rs` — re-export `BreakpointSpec`/`Pause`/`DebugStop` as needed.
- `crates/wren-dap/src/session.rs` — driver event pump (`run_until_stop` → loop over `wait_event`); `DriverCommand::Pause`.
- `crates/wren-dap/src/server.rs` — `setBreakpoints` reads condition/logMessage; `pause` request; capabilities; `Pause` handle.
- Tests: `debug.rs`, `crates/wren-dap/tests/dap_e2e.rs`, READMEs.

---

## Task 1: `BreakpointSpec` model + stop `reason` (behavior-preserving)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-dap/src/server.rs` (build specs from lines)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct BreakpointSpec { condition: Option<Result<Expr, String>>, log_segments: Option<Vec<LogSeg>> }`; `enum LogSeg { Text(String), Expr(Expr) }`; `Breakpoints` backed by `HashMap<i32, BreakpointSpec>` with `set(HashMap<i32, BreakpointSpec>)`, `pub fn from_lines(HashSet<i32>) -> HashMap<i32, BreakpointSpec>`, `pub(crate) fn spec(&self, line: i32) -> Option<BreakpointSpec>`; `DebugEvent::Stopped { line: i32, reason: &'static str }`.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests (a plain breakpoint still stops; reason is "breakpoint"):

```rust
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
```

(`wait_stopped` keeps returning the line; this asserts the model rework didn't break plain breakpoints. The `reason` is observed in later tasks/DAP.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::plain_breakpoint_still_stops_with_reason`
Expected: PASS already if you've changed nothing — so FIRST make the model change compile-break, OR treat this as a regression guard you keep green while reworking. (Acceptable: this task is a behavior-preserving refactor; the test is a regression guard. Run the FULL debug suite as the real gate in Step 5.)

- [ ] **Step 3: Rework `Breakpoints` + `BreakpointSpec`**

In `debug.rs` (add `use wren_syntax::ast::Expr;`):

```rust
/// A parsed condition / log message attached to a breakpoint line.
#[derive(Debug, Clone)]
pub struct BreakpointSpec {
    /// Parsed condition (`Ok` = AST, `Err` = parse error message). `None` = unconditional.
    pub(crate) condition: Option<Result<Expr, String>>,
    /// Parsed log-message segments. `Some` = a logpoint (does not stop).
    pub(crate) log_segments: Option<Vec<LogSeg>>,
}

#[derive(Debug, Clone)]
pub(crate) enum LogSeg { Text(String), Expr(Expr) }

impl BreakpointSpec {
    /// A plain breakpoint (no condition, not a logpoint).
    pub fn plain() -> Self { BreakpointSpec { condition: None, log_segments: None } }
}

#[derive(Clone)]
pub struct Breakpoints(Arc<Mutex<HashMap<i32, BreakpointSpec>>>);

impl Breakpoints {
    pub fn new(lines: HashSet<i32>) -> Self {
        Breakpoints(Arc::new(Mutex::new(Self::from_lines(lines))))
    }
    /// Build a plain spec map from bare lines.
    pub fn from_lines(lines: HashSet<i32>) -> HashMap<i32, BreakpointSpec> {
        lines.into_iter().map(|l| (l, BreakpointSpec::plain())).collect()
    }
    /// Replace the breakpoint map.
    pub fn set(&self, specs: HashMap<i32, BreakpointSpec>) {
        *self.0.lock().unwrap() = specs;
    }
    /// The spec at `line`, cloned out of the lock (so the hook doesn't hold the
    /// lock across evaluation). Called by the hook on each breakpoint-candidate line.
    pub(crate) fn spec(&self, line: i32) -> Option<BreakpointSpec> {
        self.0.lock().unwrap().get(&line).cloned()
    }
}
```

(Requires `use std::collections::HashMap;` — already present.)

- [ ] **Step 4: Stop `reason` + the hook stop-decision (spec lookup)**

Change `DebugEvent::Stopped { line: i32 }` to `Stopped { line: i32, reason: &'static str }`. Update `wait_stopped` to destructure `Stopped { line, .. }`.

In `debug_hook_trampoline`, replace the `bp_hit`/stop block. For Task 1, any spec at the line stops (condition/log handled in Tasks 2/4); reason computed:

```rust
        let bp_hit = hook.breakpoints.spec(line).is_some();
        let step_hit = match hook.step {
            Some(s) => match s.kind {
                StepKind::Over => depth <= s.start_depth,
                StepKind::Into => true,
                StepKind::Out => depth < s.start_depth,
            },
            None => false,
        };
        if !bp_hit && !step_hit {
            return;
        }
        hook.step = None;
        let reason = if bp_hit { "breakpoint" } else { "step" };

        hook.ref_table.clear();
        hook.next_ref = 1;
        let _ = hook.event_tx.send(DebugEvent::Stopped { line, reason });
```

- [ ] **Step 5: Migrate the DAP `setBreakpoints` caller**

In `crates/wren-dap/src/server.rs`, the `setBreakpoints` arm builds a spec map from lines (no condition/log yet — added in Task 6):

```rust
                let specs = lines.iter()
                    .map(|l| (*l as i32, wren_core::vm::BreakpointSpec::plain()))
                    .collect();
                breakpoints.set(specs);
```

(Import `BreakpointSpec` and re-export it from `wren_core::vm` under the `debug` feature in `mod.rs`.)

- [ ] **Step 6: Run the suites**

Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo test -p wren-core --features debug --test debug_phase2`
Run: `cargo test -p wren-dap --test dap_e2e`
Run: `cargo build -p wren-core` (feature off)
Expected: all PASS (behavior-preserving: plain breakpoints stop, the model just carries optional condition/log now).

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm crates/wren-dap/src/server.rs
git commit -m "feat(debug): breakpoint spec model (condition/log) + stop reason"
```

---

## Task 2: conditional breakpoints (evaluate condition)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: Phase 6 `eval_node`, `to_prim`, `truthy`. Produces: condition gating in the hook (break only when truthy; error/false → don't break — silent for now; warning Output added in Task 3).

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn conditional_breakpoint_stops_only_when_true() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // Loop body line 2; condition `i == 2` should stop only when i==2.
        let src = "for (i in 0..4) {\n  System.print(i)\n}\n";
        // Build a spec map with a condition on line 2.
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<i32, BreakpointSpec> = HashMap::new();
        map.insert(2, BreakpointSpec::with_condition("i == 2"));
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
        let s = session.scopes(0);
        let vars = session.variables(s[0].var_ref);
        assert!(vars.iter().any(|v| v.name == "i" && v.value == "2"));
        session.resume();
        assert!(handle.join().unwrap());
    }
```

Add a test constructor `BreakpointSpec::with_condition(&str) -> Self` that parses the condition (used by tests + Task 6):

```rust
impl BreakpointSpec {
    pub fn with_condition(expr: &str) -> Self {
        BreakpointSpec {
            condition: Some(wren_syntax::parser::parse_expression(expr).map_err(|e| e)),
            log_segments: None,
        }
    }
}
```

(`parse_expression` returns `Result<Expr, String>`, which is exactly the `condition` shape.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::conditional_breakpoint_stops_only_when_true`
Expected: FAIL — currently any spec stops (so it would stop at i==0 first), and `with_condition` is missing.

- [ ] **Step 3: Evaluate the condition in the hook**

Replace `let bp_hit = hook.breakpoints.spec(line).is_some();` with condition handling. Add a helper that decides whether a spec breaks at the current frame:

```rust
        let bp_hit = match hook.breakpoints.spec(line) {
            None => false,
            Some(spec) => spec_breaks(vm, fiber, &spec),
        };
```

```rust
/// Whether a breakpoint spec should cause a stop at the current (innermost) frame.
/// (Task 2: condition only — logpoints/warnings added in Tasks 3/4.)
fn spec_breaks(vm: *mut WrenVM, fiber: *mut ObjFiber, spec: &BreakpointSpec) -> bool {
    // A logpoint never stops (Task 4 emits its output); for now treat presence of
    // log_segments as "don't stop".
    if spec.log_segments.is_some() {
        return false;
    }
    match &spec.condition {
        None => true,
        Some(Err(_)) => false, // parse error → don't break (warn in Task 3)
        Some(Ok(ast)) => match eval_node(vm, fiber, 0, ast).and_then(to_prim) {
            Ok(p) => truthy(&p),
            Err(_) => false,   // eval error → don't break (warn in Task 3)
        },
    }
}
```

- [ ] **Step 4: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::conditional_breakpoint_stops_only_when_true`
Run: `cargo test -p wren-core --features debug debug::`
Expected: PASS — stops only at i==2.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): conditional breakpoints (evaluate condition at hit)"
```

---

## Task 3: event pump (`Output` + `wait_event`) + condition-error warn-once + driver rework

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-core/src/vm/mod.rs`
- Modify: `crates/wren-dap/src/session.rs` (driver pump)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `DebugEvent::Output { text: String, category: &'static str }`; `pub enum DebugStop { Stopped { line: i32, reason: &'static str }, Output { text: String, category: &'static str }, Terminated }`; `DebugSession::wait_event() -> DebugStop` (kept `wait_stopped` loops past `Output`); a hook `warned_lines: HashSet<i32>`; condition errors emit a one-time `Output`.

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn broken_condition_warns_once_and_does_not_stop() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "for (i in 0..3) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map = HashMap::new();
        map.insert(2, BreakpointSpec::with_condition("nope > 0")); // unknown var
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
                    if text.contains("condition") { warnings += 1; }
                }
                DebugStop::Stopped { .. } => { stops += 1; session.resume(); }
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "broken condition must not stop");
        assert_eq!(warnings, 1, "must warn exactly once");
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::broken_condition_warns_once_and_does_not_stop`
Expected: FAIL — `wait_event`/`DebugStop`/`Output` missing.

- [ ] **Step 3: Add `Output` event + `DebugStop` + `wait_event`**

In `debug.rs`:

```rust
/// An outcome from pumping the debug event stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugStop {
    Stopped { line: i32, reason: &'static str },
    Output { text: String, category: &'static str },
    Terminated,
}
```

Add `DebugEvent::Output { text: String, category: &'static str }`. Add the controller method, and make `wait_stopped` loop past `Output`:

```rust
    /// Pump the next debug event (stop / async output / termination).
    pub fn wait_event(&self) -> DebugStop {
        match self.event_rx.recv() {
            Ok(DebugEvent::Stopped { line, reason }) => DebugStop::Stopped { line, reason },
            Ok(DebugEvent::Output { text, category }) => DebugStop::Output { text, category },
            _ => DebugStop::Terminated,
        }
    }

    pub fn wait_stopped(&self) -> Option<i32> {
        loop {
            match self.event_rx.recv() {
                Ok(DebugEvent::Stopped { line, .. }) => return Some(line),
                Ok(DebugEvent::Output { .. }) => continue, // ignore async output
                _ => return None,
            }
        }
    }
```

Add `warned_lines: HashSet<i32>` to `DebugHook` (init empty in `new_with_breakpoints`).

- [ ] **Step 4: Emit the warn-once Output**

`spec_breaks` now needs to warn (it must touch the hook's `warned_lines` + `event_tx`). Inline the condition logic into the hook (it has `hook`), or pass `hook` to `spec_breaks` for the warn path. Replace the `bp_hit` computation:

```rust
        let bp_hit = match hook.breakpoints.spec(line) {
            None => false,
            Some(spec) if spec.log_segments.is_some() => false, // logpoint (Task 4)
            Some(spec) => match &spec.condition {
                None => true,
                Some(Err(msg)) => { warn_condition_once(hook, line, msg); false }
                Some(Ok(ast)) => match eval_node(vm, fiber, 0, ast).and_then(to_prim) {
                    Ok(p) => truthy(&p),
                    Err(msg) => { warn_condition_once(hook, line, &msg); false }
                },
            },
        };
```

```rust
fn warn_condition_once(hook: &mut DebugHook, line: i32, msg: &str) {
    if hook.warned_lines.insert(line) {
        let text = format!("breakpoint condition error at line {line}: {msg}\n");
        let _ = hook.event_tx.send(DebugEvent::Output { text, category: "stderr" });
    }
}
```

(Remove the standalone `spec_breaks` from Task 2; the logic now lives in the hook for `hook`/`event_tx` access. Keep it pure otherwise — `eval_node` doesn't touch `hook`.)

- [ ] **Step 5: Rework the `wren-dap` driver to pump events**

In `crates/wren-dap/src/session.rs`, replace `run_until_stop` (which called `wait_stopped`) with an event-pump loop using `wait_event`. It no longer takes a `reason` param (the reason comes from the event):

```rust
fn run_until_stop(writer: &Writer, seq: &Arc<Seq>, session: &DebugSession) {
    loop {
        match session.wait_event() {
            wren_core::vm::DebugStop::Output { text, category } => {
                write(writer, &event(seq, "output", json!({ "category": category, "output": text })));
            }
            wren_core::vm::DebugStop::Stopped { line, reason } => {
                write(writer, &event(seq, "stopped", json!({
                    "reason": reason, "threadId": 1, "line": line, "allThreadsStopped": true,
                })));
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
```

Update its callers (Launch/Continue/Next/StepIn/StepOut arms) to drop the `reason` argument — the reason now rides on the event. Re-export `DebugStop` from `wren_core::vm` (gated).

- [ ] **Step 6: Run the test + suites**

Run: `cargo test -p wren-core --features debug debug::tests::broken_condition_warns_once_and_does_not_stop`
Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo test -p wren-dap --test dap_e2e` (driver pump still serves breakpoint/step/terminate)
Run: `cargo build -p wren-core` (feature off)
Expected: all PASS — one warning, no stop; existing DAP flows unaffected.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm crates/wren-dap/src/session.rs
git commit -m "feat(debug): event pump (Output) + condition-error warn-once"
```

---

## Task 4: logpoints

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `BreakpointSpec::with_log(&str)` (parse a logMessage into `LogSeg`s); on hit, evaluate `{expr}` segments and emit a single `Output`, no stop. Adds `eval_value_to_string` (hook-free render).

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn logpoint_emits_output_and_does_not_stop() {
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "for (i in 0..2) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map = HashMap::new();
        map.insert(2, BreakpointSpec::with_log("i is {i}"));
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
                DebugStop::Stopped { .. } => { stops += 1; session.resume(); }
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(stops, 0, "logpoint must not stop");
        assert!(logs.iter().any(|l| l.contains("i is 0")));
        assert!(logs.iter().any(|l| l.contains("i is 1")));
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::logpoint_emits_output_and_does_not_stop`
Expected: FAIL — `with_log` missing; logpoint emits nothing yet.

- [ ] **Step 3: Parse the log message into segments**

```rust
impl BreakpointSpec {
    pub fn with_log(message: &str) -> Self {
        BreakpointSpec { condition: None, log_segments: Some(parse_log_message(message)) }
    }
}

/// Split a logMessage on `{ ... }` into literal text and parsed expressions.
/// An unparseable `{expr}` becomes a `Text` segment of the raw `{expr}`.
fn parse_log_message(msg: &str) -> Vec<LogSeg> {
    let mut segs = Vec::new();
    let mut rest = msg;
    while let Some(open) = rest.find('{') {
        if open > 0 { segs.push(LogSeg::Text(rest[..open].to_string())); }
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
    if !rest.is_empty() { segs.push(LogSeg::Text(rest.to_string())); }
    segs
}
```

- [ ] **Step 4: Emit the logpoint output in the hook**

In the hook stop-decision, before the `bp_hit` computation, handle logpoints (they don't set `bp_hit`). Replace the logpoint short-circuit arm:

```rust
        // Logpoint: format + emit output, never stop.
        if let Some(spec) = hook.breakpoints.spec(line) {
            if let Some(segs) = &spec.log_segments {
                let text = format_logpoint(vm, fiber, segs);
                let _ = hook.event_tx.send(DebugEvent::Output { text, category: "stdout" });
                // fall through; a logpoint never sets bp_hit
            }
        }
```

then the existing `bp_hit` match (which already returns `false` for `log_segments.is_some()`), `step_hit`, etc. Add the formatter + the hook-free string render:

```rust
fn format_logpoint(vm: *mut WrenVm, fiber: *mut ObjFiber, segs: &[LogSeg]) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg {
            LogSeg::Text(t) => out.push_str(t),
            LogSeg::Expr(ast) => match eval_node(vm, fiber, 0, ast) {
                Ok(v) => out.push_str(&eval_value_to_string(vm, &v)),
                Err(msg) => out.push_str(&format!("<error: {msg}>")),
            },
        }
    }
    out.push('\n');
    out
}
```

Extract `eval_value_to_string(vm, &EvalValue) -> String` from the existing `render_eval` (the string half — `Handle` → `cstr(shimDebugRenderValue(vm, h))`; primitives → formatted), and have `render_eval` call it (so the slot/variables rendering is unchanged). `eval_value_to_string` takes no `hook`.

- [ ] **Step 5: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::logpoint_emits_output_and_does_not_stop`
Run: `cargo test -p wren-core --features debug debug::`
Expected: PASS — `i is 0` / `i is 1` logged, no stop.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): logpoints (evaluate {expr}, emit output, do not stop)"
```

---

## Task 5: pause / interrupt

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-core/src/vm/mod.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct Pause(Arc<AtomicBool>)` (`new`, `request(&self)`, `pub(crate) fn take(&self) -> bool`); `DebugSession::new_with_handles(breakpoints: Breakpoints, pause: Pause)`; hook checks pause each line → stop reason `"pause"`. `new_with_breakpoints` delegates with a fresh `Pause`.

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn pause_stops_at_next_line() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let bps = Breakpoints::new(HashSet::new());
        let pause = Pause::new();
        let (session, hook) = DebugSession::new_with_handles(bps, pause.clone());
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
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::pause_stops_at_next_line`
Expected: FAIL — `Pause`/`new_with_handles` missing.

- [ ] **Step 3: Add `Pause` + wire the hook**

```rust
#[derive(Clone)]
pub struct Pause(Arc<std::sync::atomic::AtomicBool>);

impl Pause {
    pub fn new() -> Self { Pause(Arc::new(std::sync::atomic::AtomicBool::new(false))) }
    /// Request a pause (consumed at the next line).
    pub fn request(&self) { self.0.store(true, std::sync::atomic::Ordering::SeqCst); }
    /// Consume a pending pause.
    pub(crate) fn take(&self) -> bool { self.0.swap(false, std::sync::atomic::Ordering::SeqCst) }
}

impl Default for Pause { fn default() -> Self { Self::new() } }
```

Add `pause: Pause` to `DebugHook`. Add `new_with_handles(breakpoints, pause)` (the full constructor) and make `new_with_breakpoints(breakpoints)` call it with `Pause::new()`.

In the hook stop-decision, after computing `bp_hit`/`step_hit`, add pause:

```rust
        let pause_hit = hook.pause.take();
        if !bp_hit && !step_hit && !pause_hit {
            return;
        }
        hook.step = None;
        let reason = if bp_hit { "breakpoint" } else if pause_hit { "pause" } else { "step" };
```

- [ ] **Step 4: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::pause_stops_at_next_line`
Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo build -p wren-core` (feature off)
Expected: PASS — first line stops with reason `pause`.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-core/src/vm
git commit -m "feat(debug): pause/interrupt (stop at next line on request)"
```

---

## Task 6: DAP wiring — conditions/logpoints/pause + capabilities + e2e + docs

**Files:**
- Modify: `crates/wren-dap/src/server.rs` (setBreakpoints condition/log; pause; capabilities; Pause handle)
- Modify: `crates/wren-dap/src/session.rs` (`DriverCommand::Pause` if routed via driver, or handle on reader)
- Modify: `crates/wren-dap/tests/dap_e2e.rs`, READMEs

**Interfaces:**
- Consumes: `BreakpointSpec::{with_condition, with_log, plain}`, `Pause`, the event pump.

- [ ] **Step 1: Write the failing e2e tests**

Add to `dap_e2e.rs`:
- conditional: `setBreakpoints` with `breakpoints:[{line, condition:"i == 2"}]` on a loop; assert the `stopped` event's `line` corresponds to the i==2 iteration (verify via a `variables` read of `i` == "2"); continue → terminated.
- logpoint: `setBreakpoints` with `[{line, logMessage:"i={i}"}]`; assert one or more `output` events containing `i=` and NO `stopped` before `terminated`.
- pause: launch a program that loops/prints; send `pause`; assert a `stopped` event with `reason:"pause"`; continue → terminated. (Use a fixture that runs long enough to pause; if timing is flaky, prefer the core-level pause test as the authority and keep the e2e pause assertion lenient — a `stopped(pause)` OR clean termination — and report if flaky.)

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-dap --test dap_e2e` (the new tests fail — condition/log/pause not wired)
Expected: FAIL.

- [ ] **Step 3: Wire `setBreakpoints` (condition + logMessage)**

In `server.rs` `setBreakpoints`, build specs per breakpoint:

```rust
                let specs = args["breakpoints"].as_array().map(|a| a.iter().filter_map(|b| {
                    let line = b["line"].as_i64()? as i32;
                    let spec = if let Some(log) = b["logMessage"].as_str() {
                        wren_core::vm::BreakpointSpec::with_log(log)
                    } else if let Some(cond) = b["condition"].as_str().filter(|c| !c.is_empty()) {
                        wren_core::vm::BreakpointSpec::with_condition(cond)
                    } else {
                        wren_core::vm::BreakpointSpec::plain()
                    };
                    Some((line, spec))
                }).collect()).unwrap_or_default();
                breakpoints.set(specs);
                // verified response as before
```

- [ ] **Step 4: Capabilities + pause request + Pause handle**

In `server.rs` `initialize` body add:

```rust
                    "supportsConditionalBreakpoints": true,
                    "supportsLogPoints": true,
```

Create a `Pause` in `run` (like `breakpoints`), pass a clone into `spawn_driver`/the launch path so the hook shares it (via `DebugSession::new_with_handles`), and keep a clone on the reader. Add the `pause` arm (reader thread):

```rust
            "pause" => {
                pause.request();
                write(&writer, &response_with_seq(&seq, &message, json!({})));
            }
```

Update `launch` in `session.rs` to build the session with `new_with_handles(breakpoints.clone(), pause.clone())`.

- [ ] **Step 5: Run the e2e + full suites**

Run: `cargo test -p wren-dap --test dap_e2e`
Run: `cargo test --workspace` (feature off)
Run: `cargo test -p wren-core --features debug`
Expected: all PASS.

- [ ] **Step 6: Docs**

Update `crates/wren-dap/README.md` + `editors/vscode/README.md`: breakpoints now support **conditions** (`i == 2`) and **logpoints** (`x={x}` — logs without stopping); the debugger supports **pause** (interrupt a running program). Note: a condition that errors doesn't break and warns once; `hitCondition` and exception breakpoints are not yet supported.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md
git commit -m "feat(dap): conditional breakpoints, logpoints, and pause"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — breakpoint spec model* → Task 1 (`BreakpointSpec`/`LogSeg`, map, `from_lines`, `spec`).
- *Component 1 — conditional breakpoints + warn-once* → Task 2 (condition eval) + Task 3 (warn-once Output).
- *Component 2 — logpoints + event pump* → Task 3 (`Output`/`wait_event`/driver pump) + Task 4 (logpoints).
- *Component 3 — pause* → Task 5 (`Pause` + hook check + reason).
- *Component 4 — DAP wiring + capabilities* → Task 6.
- *Stop reason field* → Task 1 (added) + Task 5 (`pause`).
- *Testing (unit per feature, e2e, regression)* → Tasks 1–6.
- *Deferred (hitCondition, exception-on-error)* → not built.

**Placeholder scan:** No TBD/TODO. Task 1 Step 2 explicitly frames the test as a behavior-preserving regression guard (the model rework can't "fail first" in the usual sense) with the full-suite run as the real gate — a stated, justified deviation from strict red-first, not a placeholder.

**Type consistency:** `BreakpointSpec { condition: Option<Result<Expr,String>>, log_segments: Option<Vec<LogSeg>> }` + `plain/with_condition/with_log`; `Breakpoints` (`set(HashMap)`, `from_lines`, `spec`); `DebugEvent::{Stopped{line,reason}, Output{text,category}}`; `DebugStop`; `wait_event`/`wait_stopped`; `Pause`/`new_with_handles`; `eval_node`/`to_prim`/`truthy`/`eval_value_to_string` (Phase 6 reuse) are consistent across tasks. `run_until_stop` loses its `reason` param in Task 3 (reason rides the event); Task 3 Step 5 updates all its callers.

**Ordering:** Task 1 reworks the model behavior-preservingly; Task 2 adds condition gating (testable via `wait_stopped`); Task 3 introduces the `Output` pump with its first producer (the condition warning) + the driver rework; Task 4 adds logpoints (second `Output` producer); Task 5 adds pause (the third stop source); Task 6 wires DAP + e2e. Each ends green and independently reviewable.
