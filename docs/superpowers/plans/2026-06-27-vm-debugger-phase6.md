# VM Debugger — Phase 6 Implementation Plan (evaluate/watch)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement DAP `evaluate` — a safe, non-executing expression evaluator that reads a paused frame's live state (identifiers, fields, indexing, operators) without running Wren.

**Architecture:** `wren-syntax` gains `parse_expression`. The debug core adds an `EvalValue` AST-walk interpreter (`DebugSession::evaluate`) that runs in the parked hook, resolving path expressions to live `u64` value handles (renderable + expandable via Phase 5's reference table) and computing operators on Rust-side primitives extracted from handles via new shims. The `wren-dap` driver adds an `evaluate` handler. Method/getter calls are unsupported (no VM re-entry while parked).

**Tech Stack:** Rust (`wren-syntax`, `wren-core`, `wren-dap`), C (`csrc/shim.c`), FFI, serde_json.

## Global Constraints

- All evaluator runtime code behind the `debug` feature; runs in the parked hook on the VM thread. Parsing is pure.
- A C `Value` crosses the FFI only as a `u64` handle, valid while parked (Phase 5 contract); never dereferenced in Rust. New shims extract primitives from a handle / find a field by name.
- Reuses Phase 5: the read shims (locals/module/field/list/map enumeration), the per-stop reference table + expandability (`value_ref`), the instance field-name registry (`class_fields`) including its inheritance offset.
- `wren-syntax::parse_expression` is pure (no `debug` feature). No new dependencies.
- No VM execution: method/getter calls, ranges, `is`, ternary, interpolation, list/map literals, bitwise/shift ops, assignment → a clear "unsupported" error, never a panic.

---

## File Structure

- `crates/wren-syntax/src/parser.rs` — `pub fn parse_expression(&str) -> Result<Expr, String>`.
- `crates/wren-core/csrc/shim.{c,h}` + `src/vm/ffi.rs` — primitive-extraction shims.
- `crates/wren-core/src/vm/debug.rs` — `EvalValue`, `EvalOutcome`, the AST evaluator, field-by-name helper, the `Evaluate` command + `DebugSession::evaluate`, re-exports.
- `crates/wren-dap/src/session.rs` + `src/server.rs` — `evaluate` request + `supportsEvaluateForHovers`.
- Tests: `wren-syntax` parser tests, `debug.rs` tests, `crates/wren-dap/tests/dap_e2e.rs`, READMEs.

---

## Task 1: `wren-syntax::parse_expression`

**Files:**
- Modify: `crates/wren-syntax/src/parser.rs`
- Test: `crates/wren-syntax/tests/parser_tests.rs` (or an inline test module)

**Interfaces:**
- Produces: `pub fn parse_expression(source: &str) -> Result<wren_syntax::ast::Expr, String>`.

- [ ] **Step 1: Write the failing test**

In `crates/wren-syntax/tests/parser_tests.rs` (or wherever parser tests live):

```rust
#[test]
fn parse_expression_parses_a_binary_expr() {
    use wren_syntax::parser::parse_expression;
    use wren_syntax::ast::ExprKind;
    let e = parse_expression("a + b").expect("parses");
    assert!(matches!(e.kind, ExprKind::Binary { .. }));
}

#[test]
fn parse_expression_rejects_trailing_garbage_and_statements() {
    use wren_syntax::parser::parse_expression;
    assert!(parse_expression("a + ").is_err());
    assert!(parse_expression("var x = 1").is_err());
}
```

(Confirm the public path to `parse_expression` and `ExprKind`; adjust the `use` to the crate's actual module layout.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-syntax parse_expression`
Expected: FAIL to compile — `parse_expression` not found.

- [ ] **Step 3: Implement `parse_expression`**

In `crates/wren-syntax/src/parser.rs`, add a free function near `parse`:

```rust
/// Parse a single expression. Returns the `Expr` AST, or an error message on a
/// parse failure or trailing input. Used by the debugger's `evaluate`.
pub fn parse_expression(source: &str) -> Result<crate::ast::Expr, String> {
    let mut parser = Parser::new(source);
    let expr = parser.expression();
    if let Some(diag) = parser.diagnostics.first() {
        return Err(diag.message.clone());
    }
    // The pratt parser stops at the first token it can't consume; if that isn't
    // EOF, there was trailing input.
    if !parser.is_at_eof() {
        return Err("unexpected trailing input after expression".to_string());
    }
    Ok(expr)
}
```

Verify the exact internal API: `Parser::new`, the `expression()` method (the pratt entry — confirm its name/visibility within the module), the `diagnostics` field (and that `Diagnostic` has a `message: String`), and an end-of-input check. If there's no `is_at_eof()` helper, check the current token type against the `Eof`/end token (e.g. `parser.current.token_type == TokenType::Eof`). Adapt the EOF check to the actual token API. (`expression()` and `Parser` are private to the module; a `pub fn` in the same file can call them.)

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wren-syntax parse_expression`
Expected: both PASS.

- [ ] **Step 5: No regression**

Run: `cargo test -p wren-syntax` (existing parser tests unaffected — the addition is additive)
Expected: all PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-syntax/src/parser.rs crates/wren-syntax/tests/parser_tests.rs
git commit -m "feat(syntax): parse_expression for single-expression parsing"
```

---

## Task 2: Evaluator core — paths (identifier / field / index / this / literals)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-core/src/vm/mod.rs` (re-export `EvalOutcome` if exposed)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct EvalOutcome { pub result: String, pub var_ref: i64 }`; `DebugSession::evaluate(frame_index: i32, expr: &str) -> Result<EvalOutcome, String>`. Internal `EvalValue` enum and the path-node evaluator. (Operators arrive in Task 3; they return an `"unsupported expression"` error for now.)

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests:

```rust
    #[test]
    fn evaluate_paths_locals_fields_and_index() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
class Point {
  construct new(x, y) { _x = x
 _y = y }
}
{
  var n = 41
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(n)
}
";
        // Breakpoint at System.print(n) (n, list, p in scope).
        let (session, hook) = DebugSession::new(HashSet::from([9]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(9));

        assert_eq!(session.evaluate(0, "n").unwrap().result, "41");
        assert_eq!(session.evaluate(0, "list[0]").unwrap().result, "10");
        assert_eq!(session.evaluate(0, "p.x").unwrap().result, "1"); // field _x
        assert!(session.evaluate(0, "list").unwrap().var_ref > 0);  // expandable
        assert!(session.evaluate(0, "nope").is_err());             // unknown ident

        session.resume();
        assert!(handle.join().unwrap());
    }
```

(Confirm the breakpoint line against the source layout.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::evaluate_paths_locals_fields_and_index`
Expected: FAIL — `evaluate` missing.

- [ ] **Step 3: Add `EvalValue`, `EvalOutcome`, the command/event**

In `debug.rs`:

```rust
/// The result of evaluating an expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalOutcome { pub result: String, pub var_ref: i64 }

/// An evaluated value: either a live VM value handle, or a computed primitive.
enum EvalValue {
    Handle(u64),
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}
```

Add `DebugCommand::Evaluate { frame_index: i32, expr: String }` and
`DebugEvent::Evaluate(Result<EvalOutcome, String>)`.

Controller method:

```rust
    pub fn evaluate(&self, frame_index: i32, expr: &str) -> Result<EvalOutcome, String> {
        let _ = self.cmd_tx.send(DebugCommand::Evaluate { frame_index, expr: expr.to_string() });
        match self.event_rx.recv() {
            Ok(DebugEvent::Evaluate(r)) => r,
            _ => Err("debug session ended".to_string()),
        }
    }
```

Service it in the trampoline command loop:

```rust
                Ok(DebugCommand::Evaluate { frame_index, expr }) => {
                    let r = eval_expression(vm, fiber, hook, frame_index, &expr);
                    let _ = hook.event_tx.send(DebugEvent::Evaluate(r));
                }
```

- [ ] **Step 4: Implement the path evaluator**

Add to `debug.rs` (reuses Phase 5 helpers: the locals/module resolution, `value_ref`, `cstr`, `class_fields`, and the value/list/map/instance shims). `eval_expression` parses then walks; this task handles path + literal nodes and errors on operators:

```rust
fn eval_expression(
    vm: *mut WrenVM, fiber: *mut ObjFiber, hook: &mut DebugHook,
    frame_index: i32, expr: &str,
) -> Result<EvalOutcome, String> {
    let ast = wren_syntax::parser::parse_expression(expr)?;
    let value = eval_node(vm, fiber, frame_index, &ast)?;
    Ok(render_eval(vm, hook, value))
}

fn eval_node(
    vm: *mut WrenVM, fiber: *mut ObjFiber, frame_index: i32,
    node: &wren_syntax::ast::Expr,
) -> Result<EvalValue, String> {
    use wren_syntax::ast::ExprKind as K;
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
        K::DotCall { receiver, method, args: None, block_arg: None } => {
            let recv = expect_handle(eval_node(vm, fiber, frame_index, receiver)?)?;
            // Property access reads the instance field `_<method>`.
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
        // Operators handled in Task 3:
        K::Unary { .. } | K::Binary { .. } | K::LogicalAnd { .. } | K::LogicalOr { .. } => {
            Err("operators not yet supported".to_string())
        }
        _ => Err("unsupported expression".to_string()),
    }
}
```

Helpers (this task):
- `resolve_variable(vm, fiber, frame, name) -> Option<u64>`: search the frame's
  in-scope locals (DebugInfo filter, like `locals_of`) for a name match → its slot
  value handle; else the module variables (name match) → handle.
- `receiver_handle(fiber, frame) -> Option<u64>`: the frame's slot 0 value
  (`shimDebugSlotValue(.., 0)`); `None` if OOB.
- `find_field(vm, instance_handle, field_name) -> Option<u64>`: if the handle is
  an instance, get its class name, get `class_fields(class)` with the Phase 5
  inheritance offset, find the index whose registered name == `field_name`, read
  `shimDebugInstanceFieldAt(handle, index)`. (Verify the exact `_`-prefixed form
  and normalize: `K::Field` may carry `_x` or `x`; `DotCall` builds `_method`.
  Match against the registered names which are `_`-prefixed.)
- `index_value(vm, recv_handle, index: EvalValue) -> Result<EvalValue, String>`:
  list → numeric index → `shimDebugListAt` (bounds → error); map → iterate
  in-use entries, compare each rendered/extracted key to the index → value;
  not found / wrong type → error. Returns `EvalValue::Handle`.
- `expect_handle(EvalValue) -> Result<u64, String>`: `Handle(h) => Ok(h)`, else
  `Err("expected an object")`.
- `render_eval(vm, hook, EvalValue) -> EvalOutcome`: `Handle(h)` → `result` =
  `cstr(shimDebugRenderValue(vm, h))`, `var_ref` = `value_ref(vm, hook, h)`;
  primitives → formatted string (`Num` via the same `%.14g`-style/`format!`,
  `Str` quoted, `Bool` `true`/`false`, `Null` `null`), `var_ref: 0`.

Borrow discipline: `eval_node` does not touch `hook` (pure reads); only
`render_eval` borrows `hook` (to `value_ref`/alloc). So evaluate the AST to an
`EvalValue` first, then render with `hook` — no aliasing.

- [ ] **Step 5: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::evaluate_paths_locals_fields_and_index`
Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo build -p wren-core` (feature off)
Expected: PASS — `n`=41, `list[0]`=10, `p.x`=1 (field `_x`), `list` expandable, `nope` errors.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-core/src/vm/mod.rs
git commit -m "feat(debug): evaluate path expressions (identifier/field/index/this)"
```

---

## Task 3: Operators — unary / binary / logical + primitive shims

**Files:**
- Modify: `crates/wren-core/csrc/shim.{c,h}` + `src/vm/ffi.rs` (extraction shims)
- Modify: `crates/wren-core/src/vm/debug.rs` (operator arms)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces (C): `int shimDebugValueIsNum(uint64_t)`, `int shimDebugValueIsBool(uint64_t)`, `int shimDebugValueIsString(uint64_t)`, `double shimDebugValueAsNum(uint64_t)`, `int shimDebugValueAsBool(uint64_t)`, `const char* shimDebugValueAsCStr(uint64_t)`.
- Produces (Rust): `Unary`/`Binary`/`LogicalAnd`/`LogicalOr` evaluation in `eval_node`.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests:

```rust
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

        assert_eq!(session.evaluate(0, "n + 1").unwrap().result, "42");
        assert_eq!(session.evaluate(0, "n > 5").unwrap().result, "true");
        assert_eq!(session.evaluate(0, "n == 41").unwrap().result, "true");
        assert_eq!(session.evaluate(0, "!flag").unwrap().result, "true");
        assert_eq!(session.evaluate(0, "s == \"hi\"").unwrap().result, "true");
        assert!(session.evaluate(0, "n + s").is_err()); // type mismatch

        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::evaluate_operators`
Expected: FAIL — operators return "not yet supported".

- [ ] **Step 3: Add the primitive-extraction shims (C + ffi)**

In `shim.c` (using `IS_NUM/IS_BOOL/IS_STRING`, `AS_NUM`, `TRUE_VAL`, `AS_CSTRING`):

```c
int    shimDebugValueIsNum(uint64_t value)    { return IS_NUM((Value)value) ? 1 : 0; }
int    shimDebugValueIsBool(uint64_t value)   { return IS_BOOL((Value)value) ? 1 : 0; }
int    shimDebugValueIsString(uint64_t value) { return IS_STRING((Value)value) ? 1 : 0; }
double shimDebugValueAsNum(uint64_t value)    { return AS_NUM((Value)value); }
int    shimDebugValueAsBool(uint64_t value)   { return ((Value)value == TRUE_VAL) ? 1 : 0; }
const char* shimDebugValueAsCStr(uint64_t value) { return AS_CSTRING((Value)value); }
```

Declare in `shim.h`; add gated externs in `ffi.rs` (`u64` args; `c_int`/`c_double`/`*const c_char` returns).

- [ ] **Step 4: Implement the operator arms**

Add a coercion helper and the operator evaluation to `eval_node`. Replace the
placeholder operator arm. A `to_prim` reads a primitive from any `EvalValue`
(extracting from `Handle` via the shims):

```rust
enum Prim { Num(f64), Bool(bool), Str(String), Null }

fn to_prim(value: EvalValue) -> Result<Prim, String> {
    match value {
        EvalValue::Num(n) => Ok(Prim::Num(n)),
        EvalValue::Bool(b) => Ok(Prim::Bool(b)),
        EvalValue::Str(s) => Ok(Prim::Str(s)),
        EvalValue::Null => Ok(Prim::Null),
        EvalValue::Handle(h) => unsafe {
            if ffi::shimDebugValueIsNum(h) != 0 { Ok(Prim::Num(ffi::shimDebugValueAsNum(h))) }
            else if ffi::shimDebugValueIsBool(h) != 0 { Ok(Prim::Bool(ffi::shimDebugValueAsBool(h) != 0)) }
            else if ffi::shimDebugValueIsString(h) != 0 {
                Ok(Prim::Str(cstr(ffi::shimDebugValueAsCStr(h))))
            } else {
                Err("operand is not a primitive value".to_string())
            }
        },
    }
}
```

In `eval_node`, the operator arms (numbers are f64; `Add` concatenates strings;
comparisons cover number/string/bool/null equality + ordered number/string;
logical short-circuits on Wren truthiness where only `false`/`null` are falsey).
Use `wren_syntax::ast::{BinaryOp, UnaryOp}`:

```rust
        K::Unary { op, operand, .. } => {
            let v = to_prim(eval_node(vm, fiber, frame_index, operand)?)?;
            match op {
                UnaryOp::Negate => match v { Prim::Num(n) => Ok(EvalValue::Num(-n)),
                    _ => Err("'-' expects a number".into()) },
                UnaryOp::Not => Ok(EvalValue::Bool(!truthy(&v))),
                UnaryOp::BitwiseNot => Err("'~' is not supported".into()),
            }
        }
        K::LogicalAnd { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if !truthy(&l) { Ok(prim_to_eval(l)) } else { eval_node(vm, fiber, frame_index, right) }
        }
        K::LogicalOr { left, right } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            if truthy(&l) { Ok(prim_to_eval(l)) } else { eval_node(vm, fiber, frame_index, right) }
        }
        K::Binary { left, op, right, .. } => {
            let l = to_prim(eval_node(vm, fiber, frame_index, left)?)?;
            let r = to_prim(eval_node(vm, fiber, frame_index, right)?)?;
            eval_binary(*op, l, r)
        }
```

with helpers `truthy(&Prim) -> bool` (false for `Bool(false)`/`Null`, true
otherwise), `prim_to_eval(Prim) -> EvalValue`, and `eval_binary(BinaryOp, Prim,
Prim) -> Result<EvalValue, String>` implementing:
- arithmetic `Add/Subtract/Multiply/Divide/Modulo` on `Num`; `Add` on two `Str`
  concatenates; mismatch → error.
- comparisons `Equal/NotEqual` (any same-type pair; cross-type → not equal),
  `LessThan/LessEqual/GreaterThan/GreaterEqual` on `Num` (and `Str` lexicographic).
- `BitwiseAnd/Or/Xor/LeftShift/RightShift/Range/RangeInclusive` → `Err("operator
  not supported")`.

- [ ] **Step 5: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::evaluate_operators`
Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo build -p wren-core` (feature off)
Expected: PASS — `n+1`=42, `n>5`/`n==41`/`!flag`/`s=="hi"`=true, `n+s` errors.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/csrc crates/wren-core/src/vm
git commit -m "feat(debug): evaluate unary/binary/logical operators"
```

---

## Task 4: DAP `evaluate` + e2e + docs

**Files:**
- Modify: `crates/wren-dap/src/session.rs` (Evaluate command), `src/server.rs` (route `evaluate`; capability)
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`

**Interfaces:**
- Consumes: `DebugSession::evaluate(frame_index, expr) -> Result<EvalOutcome, String>`.
- Produces: DAP `evaluate` request handling; `supportsEvaluateForHovers: true`.

- [ ] **Step 1: Write the failing e2e test**

Add to `crates/wren-dap/tests/dap_e2e.rs` a test driving `evaluate` at a stop: a
fixture with a local `n = 41`; initialize → setBreakpoints → launch → stopped →
stackTrace(frameId) → `evaluate {expression:"n + 1", frameId}` → assert
`body.result == "42"`; `evaluate {expression:"bogus(", frameId}` → assert
`success == false`; continue → terminated. Mirror the existing e2e harness.

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e <new test name>`
Expected: FAIL — `evaluate` unhandled (benign empty response).

- [ ] **Step 3: Advertise the capability**

In `crates/wren-dap/src/server.rs`, add to the `initialize` response body:

```rust
                    "supportsEvaluateForHovers": true,
```

(alongside `supportsConfigurationDoneRequest`).

- [ ] **Step 4: Route + handle `evaluate`**

In `server.rs`, forward `evaluate` to the driver (it needs the session):

```rust
            "evaluate" => { let _ = driver.send(DriverCommand::Evaluate { request: message.clone() }); }
```

In `session.rs`, add `DriverCommand::Evaluate { request: Value }` and the arm:

```rust
                DriverCommand::Evaluate { request } => {
                    let args = &request["arguments"];
                    let expr = args["expression"].as_str().unwrap_or("");
                    let frame_id = args["frameId"].as_i64().unwrap_or(0) as i32;
                    let resp = match session.as_ref().map(|s| s.evaluate(frame_id, expr)) {
                        Some(Ok(out)) => crate::protocol::response_with_seq(&seq, &request, json!({
                            "result": out.result,
                            "variablesReference": out.var_ref,
                        })),
                        Some(Err(msg)) => crate::protocol::error_response(&seq, &request, &msg),
                        None => crate::protocol::error_response(&seq, &request, "no active session"),
                    };
                    write(&writer, &resp);
                }
```

(`evaluate` is serviced while paused, like stackTrace/variables.) Re-export
`EvalOutcome` from `wren_core::vm` if the driver needs the type by name (field
access suffices otherwise).

- [ ] **Step 5: Run the e2e test + full suites**

Run: `cargo test -p wren-dap --test dap_e2e`
Run: `cargo test --workspace` (feature off)
Run: `cargo test -p wren-core --features debug`
Expected: all PASS.

- [ ] **Step 6: Docs**

Update `crates/wren-dap/README.md` + `editors/vscode/README.md`: the watch panel
and hover now evaluate expressions — identifiers, field access (`x.foo`), indexing
(`list[0]`), and operators (`x > 5`, `n + 1`). Note the limits: no method/getter
calls, ranges, or assignment (read-only inspection); method calls report an error.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md
git commit -m "feat(dap): evaluate request for watch/hover (+ e2e, docs)"
```

---

## Self-Review

**Spec coverage:**
- *Component 1 — parse_expression* → Task 1.
- *Component 2 — EvalValue model* → Task 2 (`EvalValue` enum, Handle vs primitives).
- *Component 3 — evaluator (paths)* → Task 2; *(operators)* → Task 3.
- *Component 4 — DAP evaluate + supportsEvaluateForHovers* → Task 4.
- *Field `_foo` access; this; index* → Task 2. *Operators incl. string concat, logical short-circuit, type errors* → Task 3.
- *Expandable results (var_ref via Phase 5)* → Task 2 (`render_eval`).
- *Error messages, no panics* → Tasks 2–4 (every failure returns `Err(String)`; DAP maps to `success:false`).
- *Testing (parser unit, evaluator unit, e2e, regression)* → Tasks 1–4.
- *Deferred (method calls, ranges, is, ternary, interpolation, literals, bitwise, assignment, conditional breakpoints)* → unsupported-error arms; not built.

**Placeholder scan:** No TBD/TODO. Code steps show complete code; the few "verify the exact internal API" notes (parser `expression()`/EOF check in Task 1; the `Field` string form in Task 2) are explicit verification instructions with the fallback stated, not placeholders.

**Type consistency:** `EvalValue { Handle, Num, Bool, Str, Null }`, `EvalOutcome { result, var_ref }`, `Prim`, `DebugSession::evaluate(i32, &str) -> Result<EvalOutcome, String>`, `DebugCommand::Evaluate`/`DebugEvent::Evaluate`, `DriverCommand::Evaluate`, and the shim names (`shimDebugValueIsNum/IsBool/IsString/AsNum/AsBool/AsCStr`) are used consistently across tasks. `parse_expression -> Result<Expr, String>`. Phase 5 helpers (`value_ref`, `cstr`, `class_fields`, `shimDebugSlotValue`, list/map/instance shims) are reused, not redefined.

**Ordering:** Task 1 (parser) is independent infra; Task 2 builds the evaluator core (paths) on it + Phase 5 reads; Task 3 adds operators + extraction shims; Task 4 exposes it over DAP. Each task ends green and independently reviewable.
