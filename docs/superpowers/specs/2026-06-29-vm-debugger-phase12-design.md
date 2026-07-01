# Phase 12 — hit counts + function breakpoints

**Date:** 2026-06-29
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–11 (the complete debugger + `wren-dap` + VS Code, latest
merge `9658d4d`).

## Goal

Add two deferred DAP breakpoint capabilities:
- **`hitCondition`** on source breakpoints — break only on the Nth hit, every Nth
  hit, or after N hits.
- **Function breakpoints** (`setFunctionBreakpoints`) — break when a named
  function/method is entered.

Both reuse the existing `BreakpointSpec` / condition / evaluator machinery and the
hook's call-entry detection. No C VM patch.

## Roadmap context

The debugger roadmap (groups A–D, Phases 1–11) is complete. These are two of the
explicitly-deferred niceties (from Phases 7 and 10). Data breakpoints — the third
deferred item — are a separate, larger effort (per-line change-detection polling)
and are **not** in this phase.

## Background: how Wren functions are named

A frame's debug name (`fn->debug->name`, read via `shimDebugFrameName`) is the
compiler-assigned name:
- **Methods** — the method *signature* with `_` per argument:
  `bar(_)`, `bar(_,_)` (`codegen_class.rs:260`).
- **Getters** — the bare name: `x`. **Setters** — `x=(_)`. **Subscript** — `[_]`
  / `[_]=(_)`.
- **Constructors** — `init new(_)` (`codegen_class.rs:476`).
- **Anonymous blocks/closures** (including `Fiber.new { … }` bodies, block args) —
  all share the name `<block>` (`codegen_expr.rs:818`).

There is **no class-name prefix**, so a method name does not identify its class.

## Scope

In scope:
- `hitCondition` on source breakpoints (and, reusing the same gate, on logpoints).
- `setFunctionBreakpoints` with lenient/exact name matching, plus `condition` and
  `hitCondition` on function breakpoints.
- DAP capabilities + wiring; `stopped.reason` `"function breakpoint"`.

Out of scope (deferred):
- Data breakpoints / watchpoints.
- Class-qualified function breakpoints (names carry no class prefix — a documented
  limitation, not a feature gap this phase can close).
- Instruction / exception / logpoint-only-via-function breakpoints beyond the
  above reuse.

## Constraints

- **No C VM patch.** Only Rust/DAP changes; feature-off builds stay
  byte-identical. All debug runtime code behind the `debug` feature.
- The hook runs in the parked-hook model on the VM thread; condition evaluation
  reuses Phase 6's pure `eval_node` (no VM re-entry, no `Value` deref in Rust).
- Backward-compatible: `BreakpointSpec` gains a field but existing constructors
  (`plain`/`with_condition`/`with_log`) keep working; `new_with_handles` gains a
  handle like `Pause`/`ExceptionFilters`/`Detach` did; all Phase 1–11 tests pass.
- No new dependencies.

## Component 0 — `HitCond` (shared)

A small parsed hit-condition, used by both source and function breakpoints:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitCond { Eq(u32), Ge(u32), Gt(u32), Lt(u32), Mod(u32) }

/// Parse a DAP hitCondition string. `None` = absent or unparseable (ignored).
fn parse_hit_condition(s: &str) -> Option<HitCond>
```

Grammar (whitespace-tolerant): a bare number `N` → `Eq(N)` (the Nth hit);
`>=N` → `Ge`; `>N` → `Gt`; `<N` → `Lt`; `==N` → `Eq`; `%N` → `Mod` (every Nth,
i.e. `count % N == 0`). Anything else (or `N == 0`) → `None`. `HitCond::hits(count)`
returns whether the (already-incremented) count satisfies the condition.

## Component 1 — `hitCondition` on source breakpoints

`BreakpointSpec` gains a third field:

```rust
pub struct BreakpointSpec {
    condition: Option<Result<Expr, String>>,
    log_segments: Option<Vec<LogSeg>>,
    hit_condition: Option<HitCond>,   // new
}
```

The existing constructors keep their signatures and default `hit_condition: None`;
`setBreakpoints` sets it from the parsed `hitCondition`.

The `DebugHook` gains a **persistent** (whole-run, NOT per-stop) counter:

```rust
hit_counts: HashMap<HitKey, u32>,   // never cleared during a run
```
where `enum HitKey { Line(String, i32), Func(String) }`.

Hook stop-decision (source breakpoints), after a spec's `condition` evaluates
truthy (or is absent) and the logpoint branch is handled:
1. `let n = { let c = hit_counts.entry(Line(module,line)).or_insert(0); *c += 1; *c };`
2. If `hit_condition` is `Some(hc)` and `!hc.hits(n)` → **do not break** (and, for a
   logpoint, do not emit). Else proceed as today (break / emit).

Ordering matches DAP: the count advances only when the location is reached and the
condition is true; the hit condition then decides whether to stop.

## Component 2 — function breakpoints

A shared handle mirroring `Breakpoints`/`Pause`:

```rust
#[derive(Clone, Default)]
pub struct FunctionBreakpoints(Arc<Mutex<Vec<FnBreakSpec>>>);
struct FnBreakSpec {
    matcher: FnMatcher,
    condition: Option<Result<Expr, String>>,
    hit_condition: Option<HitCond>,
}
enum FnMatcher { Exact(String), Name(String) }
// FunctionBreakpoints: new(), set(Vec<FnBreakSpec>), pub(crate) snapshot() -> Vec<FnBreakSpec>
```

**Building the matcher** (at `setFunctionBreakpoints`): if the typed name contains
`(`, `[`, or `=` it is treated as a full signature → `Exact(name)`; otherwise
`Name(name)`.

**Matching a frame name** `fn_name` (the signature):
- `Exact(sig)` → `fn_name == sig`.
- `Name(target)` → `method_name(fn_name) == target`, where `method_name` strips a
  leading `"init "` then takes the prefix up to the first of `(`, `[`, `=` (so
  `init new(_)` → `new`, `bar(_,_)` → `bar`, `x=(_)` → `x`, getter `x` → `x`).

**Hook integration:** the hook already detects call entry via
`depth > hook.last_depth` (`debug.rs:634`). On the hook fire where depth
increased, read the new innermost frame's name (`shimDebugFrameModule` is by
module; here use `shimDebugFrameName(fiber, depth-1)`), and for each `FnBreakSpec`
whose matcher matches: evaluate `condition` against the entered frame (frame 0)
with `eval_node`; if truthy/absent, bump `hit_counts.entry(Func(fn_name))`, test
`hit_condition`; if satisfied, stop with reason `"function breakpoint"`. Function
breakpoints are checked independently of, and in addition to, line breakpoints.

`FunctionBreakpoints` is created in `run()` and threaded
`spawn_driver`→`launch`→`new_with_handles` (the hook's handle) and kept by the
reader thread for `setFunctionBreakpoints` — exactly the `Pause`/`ExceptionFilters`
sharing pattern.

## Component 3 — DAP wiring

- `initialize` capabilities: add `supportsFunctionBreakpoints: true` and
  `supportsHitConditionalBreakpoints: true`.
- `setBreakpoints`: for each source breakpoint also read `hitCondition` and store
  the parsed `HitCond` on the spec (alongside the existing condition/logMessage).
- `setFunctionBreakpoints` (reader thread, like `setBreakpoints`/`pause`): for each
  `{ name, condition?, hitCondition? }`, build a `FnBreakSpec`; call
  `function_breakpoints.set(specs)`; respond `verified: true` per entry.
- The `stopped` event carries `reason: "function breakpoint"` (the hook already
  threads `reason` through the event pump; add the new literal).

## Error handling

- Unparseable `hitCondition` → `None` (ignored; the breakpoint behaves as if no hit
  condition), consistent with the tolerant parser. No warn (unlike condition parse
  errors, which the user must see; a malformed hitCondition is benign).
- A function-breakpoint `condition` parse/eval error → don't break (reuse the
  Phase 7 "don't break on condition error" policy; the one-time warning is optional
  and may be folded in for parity).
- `<block>` as a function-breakpoint name matches every anonymous block — allowed
  but documented; the user opts into that by naming `<block>`.
- Counters live for the run; they are not reset on `setBreakpoints`/re-attach
  (re-setting a breakpoint keeps counting). Documented; acceptable for the MVP.

## Testing strategy

- **Core unit (feature-gated):**
  - `hitCondition Eq(3)` on a loop body line → stops only on the 3rd iteration;
    `Mod(2)` → stops on iterations 2,4,…; `Ge(3)` → stops on 3,4,5,…
  - a logpoint with `hitCondition Mod(2)` emits only on every other hit.
  - a function breakpoint on `bar` (lenient) → stops on entry to `bar(_)`; on
    `bar(_)` (exact) → matches that arity only, not `bar(_,_)`; a function
    breakpoint with a `condition` stops only when the condition holds; `new`
    matches a constructor `init new(_)`.
- **wren-dap e2e:** `setBreakpoints` with a `hitCondition` → stops at the right
  iteration; `setFunctionBreakpoints` → a `stopped` event with
  `reason: "function breakpoint"`; the `initialize` response advertises both new
  capabilities.
- **Regression:** full `cargo test --workspace` (feature off, byte-identical) +
  feature-on green; all Phase 1–11 behavior unchanged.

## Open risks

- **Hit-count semantics of a bare number:** this phase defines bare `N` as `Eq(N)`
  (the Nth hit). Some editors treat a bare number as `>= N`; the plan documents the
  choice and offers explicit `>=`/`%` operators for the other intents.
- **First-line vs. entry timing:** a function breakpoint fires on the first hook
  observation of the new frame (its first executed line), which is the natural
  "function entered" point; a function whose body has no executable line (rare)
  would not fire. Acceptable/documented.
- **Persistent counters + module identity:** hit counts key on `(module, line)` /
  function name; the Phase 9 stem-based module identity applies, so two
  same-stem files share a line's counter — a corner of the existing documented
  stem limitation.
- **Anonymous blocks share `<block>`:** function breakpoints cannot target a
  specific closure; documented.
