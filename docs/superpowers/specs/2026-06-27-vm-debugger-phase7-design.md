# Phase 7 — conditional breakpoints, logpoints, pause

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–6 (debugger + `wren-dap` + VS Code + inspection + evaluate, latest merge `f6808df`).

## Goal

Add the hook-stop-decision features of roadmap group C: **conditional
breakpoints** (break only when an expression is true, reusing the Phase 6
evaluator), **logpoints** (log a formatted message on hit without stopping), and
**pause** (interrupt a running program). Surfaced over DAP.

## Roadmap context

Group **C**, sliced by code surface. This phase = the three features that decide
to stop *in the hook* and touch no C error path. **Exception-on-error** (the
runtime-error-path feature, which needs a C patch + fiber-unwind handling) is
**Phase 8**.

## Scope

In scope:
- Per-breakpoint **condition** expressions (DAP `SourceBreakpoint.condition`):
  break only when the condition evaluates truthy.
- **Logpoints** (DAP `SourceBreakpoint.logMessage`): on hit, evaluate `{expr}`
  segments, emit an `output` event, and continue (don't stop).
- **Pause** (DAP `pause`): stop a running program at the next line.
- DAP capabilities + wiring; correct `stopped` reasons (`breakpoint`/`step`/`pause`).

Out of scope (deferred):
- `hitCondition` (break on Nth hit) — a per-breakpoint counter, easy to add later.
- Function / data / exception breakpoints.
- **Exception-on-error** (Phase 8).

## Constraints

- All debug runtime code behind the `debug` feature; condition/logpoint
  evaluation runs in the parked hook on the VM thread, reusing Phase 6's pure
  `eval_node` (no VM re-entry, no `Value` dereference in Rust).
- Conditions and log messages are **parsed once** at `setBreakpoints` time
  (cached `Expr` AST); hot lines never re-parse.
- A condition that errors → **don't break, warn once** (emit a one-time `output`
  naming the line + error). A `false` condition → skip silently.
- The `Breakpoints` model change preserves `DebugSession::new(HashSet<i32>)` so
  Phase 1–6 tests compile unchanged.
- No new dependencies (`wren-core` std-only; the evaluator + `wren-syntax` AST
  already exist).

## Component 0 — breakpoint model rework

`Breakpoints` changes from `Arc<Mutex<HashSet<i32>>>` to
`Arc<Mutex<HashMap<i32, BreakpointSpec>>>`:

```rust
pub struct BreakpointSpec {
    condition: Option<Result<Expr, String>>,   // parsed once; Err = parse error
    log_segments: Option<Vec<LogSeg>>,          // None = a normal breakpoint
}
enum LogSeg { Text(String), Expr(Expr) }
```

- `Breakpoints::set(specs: HashMap<i32, BreakpointSpec>)` replaces the map.
- A convenience builder turns plain lines into condition-less, log-less specs;
  `DebugSession::new(HashSet<i32>)` uses it (Phase 1–6 callers unchanged).
- The hook's `contains(line)` becomes `spec(line) -> Option<BreakpointSpec-ish>`.
  To avoid holding the breakpoints lock across FFI, the hook clones the matched
  spec's condition/log out of the lock, then evaluates. (`Expr` is owned/`Send`.)
- Parsing uses `wren_syntax::parser::parse_expression` (Phase 6). `log_segments`
  are produced by splitting `logMessage` on `{ ... }` and parsing each inner
  expression; literal text between braces becomes `LogSeg::Text`.

## Component 1 — conditional breakpoints

In the hook stop-decision, when the current line has a breakpoint spec:
- **No condition** → behaves as today (candidate to stop).
- **Condition present, parsed OK** → evaluate it against the innermost frame with
  Phase 6's `eval_node` (pure, no `hook` borrow), coerce to Wren truthiness
  (`false`/`null` falsey). Truthy → break; falsey → skip silently.
- **Condition errored** (parse error stored at set-time, or an evaluation error)
  → don't break; if this line hasn't warned yet this session, emit an `output`
  (`category: "stderr"`) `"breakpoint condition error at line N: <msg>"` and record
  the line in a hook-owned `warned_lines: HashSet<i32>` so it warns once.

The cached `Expr` means no per-hit parsing; evaluation is the only per-hit cost,
and only on lines that are breakpoints.

## Component 2 — logpoints

A spec with `log_segments` is a logpoint: on hit (after any condition passes) it
**logs instead of stopping**. Each `LogSeg::Expr` is evaluated (Phase 6) and
rendered; `LogSeg::Text` passed through; the assembled string is emitted and
execution continues — no `stopped`.

To carry an async log mid-run, add `DebugEvent::Output { text: String, category:
&'static str }` and generalize the controller's wait into an **event pump**:

- `DebugSession::wait_event() -> DebugStop` where
  `pub enum DebugStop { Stopped { line: i32, reason: &'static str }, Output { text, category }, Terminated }`.
- `wait_stopped()` is kept (loops past `Output`, returns on `Stopped`/`Terminated`)
  so Phase 1–6 callers are unaffected.
- The `wren-dap` driver's `run_until_stop` becomes a loop over `wait_event()`:
  `Output` → emit a DAP `output` event and keep pumping; `Stopped` → emit
  `stopped` and go PAUSED; `Terminated` → emit `terminated` + `exited`.

(The condition-error warning from Component 1 uses the same `Output` event.)

## Component 3 — pause / interrupt

A cloneable `Pause(Arc<AtomicBool>)` handle (mirrors `Breakpoints`):
- `Pause::new()`, `request(&self)` (store `true`), `pub(crate) fn take(&self) ->
  bool` (`swap(false)`).
- The hook holds a clone; on each line it checks `pause.take()` and, if set,
  stops with reason **`"pause"`** (independent of breakpoints/stepping).
- The DAP `pause` request (reader thread) calls `request()` on its handle clone
  and replies success immediately; the stop arrives as `stopped { reason:
  "pause" }`.

The stop **reason** is carried as a `reason: &'static str` field on both
`DebugEvent::Stopped` and `DebugStop::Stopped`: breakpoint stops report
`"breakpoint"`, step stops `"step"`, pause stops `"pause"` (defaulting to
`"breakpoint"` keeps Phase 1–6 behavior). The driver maps it to the DAP
`stopped.reason` (replacing the current `reason` it passes to `run_until_stop`).

## Component 4 — DAP wiring

- `setBreakpoints`: for each `SourceBreakpoint`, read `line`, `condition`,
  `logMessage`; build `BreakpointSpec`s (parsing condition + log segments); call
  `Breakpoints::set`. Response marks each `verified: true` (a condition/log parse
  error still verifies the breakpoint but is surfaced at runtime per Component 1).
- `initialize` capabilities: add `supportsConditionalBreakpoints: true` and
  `supportsLogPoints: true`.
- `pause`: route to the `Pause` handle; reply success.
- The driver event-pump (Component 2) emits `output` for logpoints + condition
  warnings and `stopped` with the correct reason.

## Error handling

- Condition parse error (set-time) and evaluation error (run-time) → don't break,
  warn once (Component 1). No panic; `eval_node` errors are `Result`s.
- A `logMessage` whose `{expr}` fails to evaluate → render that segment as
  `<error: msg>` inline (the log still emits; one bad interpolation doesn't drop
  the whole message).
- `pause` with no program running yet → the flag is set and consumed at the first
  line of the next run (benign), or ignored if the session ends first.

## Testing strategy

- **Debug-core unit (feature-gated):**
  - conditional bp in a loop: `i == 2` stops only on that iteration (assert the
    single stop line + that it didn't stop on i=0/1);
  - a `false` condition never stops; a broken condition (`nope > 0`) doesn't stop
    and emits exactly one warning `Output`;
  - a logpoint emits the formatted `Output` (with an evaluated `{expr}`) and does
    NOT stop;
  - pause: set the flag, then the next line yields `Stopped` with reason `pause`.
  - `wait_stopped` still works for non-logpoint flows (loops past `Output`).
- **wren-dap e2e:** `setBreakpoints` with a `condition` → stops at the right
  iteration; with a `logMessage` → an `output` event and no `stopped`; `pause`
  during a run → `stopped(pause)`.
- **Regression:** full `cargo test --workspace` (feature off) + feature-on green;
  the `Breakpoints` rework keeps Phase 1–6 unit + integration tests passing.

## Open risks

- **`DebugEvent::Stopped` reason field:** adding a `reason` to `Stopped` touches
  the Phase 1–6 stop path. The plan must update `wait_stopped`/`wait_event` and
  the driver consistently; default reason `breakpoint` keeps existing tests valid.
- **Spec cloning per hit:** the hook clones a matched breakpoint's condition/log
  `Expr` out of the lock before evaluating. `Expr` clone cost is paid only on
  breakpoint lines (not every instruction); acceptable. (Alternatively evaluate
  under the lock — the breakpoints mutex is uncontended except by the rare
  `setBreakpoints`; the plan may choose either, clone-out preferred.)
- **Pause granularity:** pause stops at the next *line* the hook observes (the
  hook is line-gated), not mid-line — standard for a line debugger. A program in
  a tight no-line-change loop would not pause until a line changes; acceptable.
- **Logpoint output ordering:** logpoint `output` events interleave with program
  `output` (both go through the shared writer); ordering is by occurrence, which
  is correct.
