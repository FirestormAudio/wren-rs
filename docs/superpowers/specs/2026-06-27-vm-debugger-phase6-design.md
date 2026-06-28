# Phase 6 — `evaluate` / watch (safe expression evaluator)

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–5 (debugger + `wren-dap` + VS Code + rich inspection, latest merge `a208a25`).

## Goal

Let a debug session evaluate an expression against a paused frame — for the DAP
`evaluate` request (watch panel, hover, repl input) — by parsing the expression
and interpreting a **safe, non-executing subset** against live frame state. This
evaluator is also the engine Phase C's conditional breakpoints will reuse.

## Roadmap context

The deferred third piece of group **B**. Order: A ✅ → B(inspection ✅, this) →
C (execution control; conditional breakpoints *consume* this evaluator) → D.

## Why non-executing

The VM thread is parked **inside** the interpreter loop while stopped. Re-entering
the interpreter to run Wren (method calls, getters, arithmetic via the VM) would
corrupt fiber/GC state. So `evaluate` never runs Wren code: it reads live values
and computes primitive operations in Rust, with method/getter calls explicitly
unsupported.

## Scope

In scope (the safe subset):
- Literals: number, string, bool, null.
- Identifiers (locals → module vars), `this`, instance field refs (`_x`).
- Property access `x.foo` → reads the instance **field `_foo`** directly (no getter).
- Indexing `x[i]` (list) / `x[key]` (map).
- Unary (`-`, `!`) and binary operators: comparisons (`== != < > <= >=`),
  arithmetic (`+ - * / %`; `+` concatenates strings), logical (`&& ||`).
- Expandable results: an expression yielding a list/map/instance returns a
  `variablesReference` so the watch panel can drill in (reuses Phase 5).
- Clear error messages for anything unsupported or ill-typed.

Out of scope (deferred):
- Method / getter calls with behavior, `super`, ranges (`..`/`...`), `is` type
  checks, ternary `?:`, string interpolation, list/map literals.
- Assignment / `setVariable`; multi-statement repl.
- `BitwiseNot`/bitwise/shift operators (numbers are f64; defer bit ops).
- Conditional breakpoints themselves (Phase C consumes this evaluator).

## Constraints

- All evaluator runtime code behind the `debug` feature; runs in the parked hook
  on the VM thread (reads live values via shims). Parsing is pure.
- A C `Value` crosses the FFI only as a `u64` handle, valid while parked (Phase 5
  contract); never dereferenced in Rust.
- Reuses Phase 5's read shims (locals/module/field/list/map) + the per-stop
  reference table. New shims only extract primitives from a handle and find a
  field by name.
- `wren-syntax` gains a pure `parse_expression` entry (no debug feature; it is a
  parsing utility). No new dependencies in `wren-core`.

## Component 1 — `wren-syntax::parse_expression`

`pub fn parse_expression(source: &str) -> Result<Expr, String>` — parses a single
expression using the existing internal expression parser, returning the `Expr`
AST or a diagnostic message. (The parser already has an `expression()` method;
this wraps it with EOF checking and surfaces parse errors as a `String`.)

## Component 2 — `EvalValue` model

```rust
enum EvalValue {
    Handle(u64),   // a live VM Value (object or primitive) — renderable + expandable
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}
```

Path expressions (identifier / field / index / `this`) yield `Handle` (the real
VM value). Operators yield computed Rust-side primitives. A `Handle` can be
coerced to a primitive for operators via new value-extraction shims
(`shimDebugValueAsNum/AsBool/AsCStr` + `IsNum/IsBool/IsString`); a coercion that
doesn't match the operator's expected type is an evaluation error.

## Component 3 — the evaluator (`wren-core`, in the parked hook)

`DebugSession::evaluate(frame_index: i32, expr: &str) -> Result<EvalOutcome, String>`
where `EvalOutcome { result: String, var_ref: i64 }`. Serviced in the parked hook
(parses with `parse_expression`, then walks the AST). AST handling (`ExprKind`):

- `Number/String/Bool/Null` → the matching `EvalValue` (`String(Vec<u8>)` decoded).
- `Grouping(e)` → evaluate `e`.
- `Variable(name)` → resolve against the frame's locals, then module variables
  (Phase 5 reads) → `Handle`. Unknown → `"unknown variable 'name'"`.
- `This` → the frame's receiver = slot 0 (`shimDebugSlotValue(.., 0)`) → `Handle`.
  Only meaningful in a method frame.
- `Field(name)` (a bare `_x`) → read field `name` of the receiver (slot 0). Field
  absent → error.
- `DotCall { receiver, method, args: None, block_arg: None }` → evaluate
  `receiver` to a `Handle` instance, read its field **`_<method>`** by name. With
  `args = Some(..)` (a real method call) → `"method calls are not supported in
  evaluate"`.
- `Subscript { receiver, args: [i] }` → evaluate receiver (`Handle` list/map) and
  the single index; list → element at numeric index; map → value whose key equals
  the evaluated index (compare primitives). Out of range / missing → error.
- `Unary { op: Negate|Not, operand }` → numeric negate / boolean not. `BitwiseNot`
  → unsupported.
- `Binary { left, op, right }` → evaluate both, coerce, compute: arithmetic
  (numbers; `Add` on strings concatenates), comparisons (numbers/strings/bool/null
  equality + ordered compares on numbers/strings). Bitwise/shift/range ops →
  unsupported. Type mismatch → error.
- `LogicalAnd/LogicalOr` → short-circuit on the left's truthiness (Wren
  truthiness: only `false`/`null` are falsey).
- Any other `ExprKind` (method calls with args, `ImplicitThisCall`, `Call`,
  `Assign`, `Super`, `Is`, `Conditional`, `Interpolation`, `List`, `Map`,
  `BlockArg`, setters) → `"unsupported expression"`.

`EvalOutcome` rendering: `Handle` → the existing renderer + `var_ref` from the
Phase 5 expandability check (an `Object` ref when the handle is an expandable
list/map/instance, else 0); `Num/Bool/Str/Null` → formatted string, `var_ref: 0`.

## Component 4 — DAP `evaluate` (`wren-dap`)

- Advertise `supportsEvaluateForHovers: true` in the `initialize` response.
- Handle the `evaluate` request: forward `{ expression, frameId }` to
  `DebugSession::evaluate(frameId, expression)`. On `Ok`, respond
  `{ result, variablesReference: var_ref }`. On `Err(msg)`, respond
  `success: false, message: msg` (VS Code shows the message inline in the watch/
  hover). The `context` field (watch/repl/hover) is accepted but does not change
  behavior.

## Error handling

Every failure path returns a descriptive `Err(String)` surfaced to the client:
parse errors, unknown variable/field, index out of range / missing key, type
mismatches, and the catch-all "unsupported expression". No panics: all shim reads
are bounds/null-guarded (Phase 5 pattern); the evaluator never dereferences a
handle in Rust.

## Testing strategy

- **`parse_expression` unit (wren-syntax):** parses `a + b`, `x.foo`, `list[0]`;
  rejects a statement / trailing garbage with an error.
- **Evaluator unit (feature-gated, at a stop):**
  - `x` (local) and a module var resolve to their values;
  - `x.foo` reads instance field `_foo`; `list[0]` reads an element; `map["k"]`
    reads a map value;
  - `x + 1`, `x > 5`, `x == "s"`, `!flag`, `a && b` compute correct results;
  - an expression yielding a list returns `var_ref > 0` (and `variables(ref)`
    expands it);
  - errors: unknown identifier, `x.method(1)` (args), `1 + "s"` (type) → clear
    `Err` messages.
- **wren-dap e2e:** `evaluate` a working expression at a stop (assert `result`);
  `evaluate` an unsupported expression (assert `success:false` + message).
- **Regression:** full `cargo test --workspace` (feature off) + feature-on green;
  the `wren-syntax` addition is additive (no parser behavior change).

## Open risks

- **Bare identifier vs field:** `Variable("x")` resolves to a local/module var
  only (no implicit `this.x`). A name that is actually a getter/field on `this`
  won't resolve as a bare identifier — the user writes `this.x` or `_x`. Documented.
- **Map key comparison:** `x[key]` compares the evaluated key against map entry
  keys by primitive value (number/string/bool/null). Object keys are not matched
  (rare); → "key not found". Acceptable.
- **String coercion lifetime:** `shimDebugValueAsCStr` returns a pointer into VM
  string memory (valid while parked); the evaluator copies it into an owned
  `String` immediately, like Phase 5's renderer.
- **`this` in non-method frames:** slot 0 is the closure, not a receiver, so
  `this`/`_field` are only meaningful in method frames; elsewhere they error or
  read a non-instance handle (guarded — field read on a non-instance errors).
- **Field-name form / normalization:** Phase 5 stores instance field names
  `_`-prefixed (`_x`) and applies an inheritance offset. Field resolution finds
  the field whose registered name matches the target — for `x.foo` the target is
  `_foo`; for a bare `Field` node the target is the node's string. The plan must
  verify the exact `Field(String)` content (with or without the leading
  underscore) and normalize so both forms resolve to the same `_`-prefixed
  registered name, reusing the Phase 5 enumeration (incl. its inheritance offset).
