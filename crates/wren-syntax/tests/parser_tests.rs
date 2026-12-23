//! Comprehensive parser tests for wren-syntax.
//!
//! Organised into sections matching the testing plan:
//!   1. Helpers
//!   2. Class & method signatures (highest priority — Field/StaticField regression)
//!   3. Expressions
//!   4. Statements & control flow
//!   5. Imports & top-level declarations
//!   6. Attributes
//!   7. Error recovery
//!   8. Snapshot / golden tests against real source files

use std::fmt::Write as _;
use wren_syntax::ast::{
    AssignTarget, BinaryOp, DefinitionKind, ExprKind, InterpolationPart, MethodBody, SignatureKind,
    StmtKind, UnaryOp,
};
use wren_syntax::parser::parse;

// ════════════════════════════════════════════════════════════════════════════
// §1  Helpers
// ════════════════════════════════════════════════════════════════════════════

/// Parse source, assert no diagnostics, return the module.
fn parse_ok(src: &str) -> wren_syntax::ast::Module {
    let result = parse(src);
    assert!(
        result.diagnostics.is_empty(),
        "unexpected diagnostics for source:\n{src}\n\ndiagnostics: {:#?}",
        result.diagnostics,
    );
    result.module
}

/// Parse source, assert at least one diagnostic is produced.
#[allow(dead_code)]
fn parse_err(src: &str) -> wren_syntax::ast::Module {
    let result = parse(src);
    assert!(
        !result.diagnostics.is_empty(),
        "expected diagnostics but got none for source:\n{src}",
    );
    result.module
}

/// Parse a self-contained class definition and return the first ClassDecl.
fn parse_class(src: &str) -> wren_syntax::ast::ClassDecl {
    let module = parse_ok(src);
    match &module.definitions[0].kind {
        DefinitionKind::Class(c) => c.clone(),
        other => panic!("expected Class definition, got {other:?}"),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// §2  Class & method signatures
// ════════════════════════════════════════════════════════════════════════════

// ── 2a  Regression: Field / StaticField tokens as method names ───────────

/// Exact regression: `foreign class _SparkApi { foreign static _version() }`
/// The lexer tokenises `_version` as TokenType::Field, not Name.
/// Prior to the fix this triggered an infinite loop in class_declaration.
#[test]
fn test_field_method_name_regression() {
    let src = r"
foreign class _SparkApi {
    foreign static _version()
    foreign static _log(msg)
}
";
    let class = parse_class(src);
    assert!(class.is_foreign);
    assert_eq!(class.name, "_SparkApi");
    assert_eq!(class.methods.len(), 2);

    let m0 = &class.methods[0];
    assert!(m0.is_static);
    assert!(m0.is_foreign);
    match &m0.signature.kind {
        SignatureKind::Method { name, params } => {
            assert_eq!(name, "_version");
            assert!(params.is_empty());
        }
        other => panic!("expected Method, got {other:?}"),
    }

    let m1 = &class.methods[1];
    assert!(m1.is_static);
    assert!(m1.is_foreign);
    match &m1.signature.kind {
        SignatureKind::Method { name, params } => {
            assert_eq!(name, "_log");
            assert_eq!(params.len(), 1);
            assert_eq!(params[0].name, "msg");
        }
        other => panic!("expected Method, got {other:?}"),
    }
}

/// `__static`-prefixed names are lexed as StaticField — must also parse as method names.
#[test]
fn test_static_field_method_name_regression() {
    let src = r"
class Foo {
    __init() {}
    static __count() {}
}
";
    let class = parse_class(src);
    assert_eq!(class.methods.len(), 2);
    match &class.methods[0].signature.kind {
        SignatureKind::Method { name, .. } => assert_eq!(name, "__init"),
        other => panic!("expected Method, got {other:?}"),
    }
    match &class.methods[1].signature.kind {
        SignatureKind::Method { name, .. } => assert_eq!(name, "__count"),
        other => panic!("expected Method, got {other:?}"),
    }
}

/// Field-named getter (no parens).
#[test]
fn test_field_name_getter() {
    let src = r"
class Foo {
    _value { 42 }
}
";
    let class = parse_class(src);
    assert_eq!(class.methods.len(), 1);
    match &class.methods[0].signature.kind {
        SignatureKind::Getter(name) => assert_eq!(name, "_value"),
        other => panic!("expected Getter, got {other:?}"),
    }
}

/// Field-named setter.
#[test]
fn test_field_name_setter() {
    let src = r"
class Foo {
    _value=(v) { }
}
";
    let class = parse_class(src);
    match &class.methods[0].signature.kind {
        SignatureKind::Setter { name, .. } => assert_eq!(name, "_value"),
        other => panic!("expected Setter, got {other:?}"),
    }
}

// ── 2b  All SignatureKind variants ──────────────────────────────────────────

#[test]
fn test_getter() {
    let class = parse_class("class C { name { \"x\" } }");
    match &class.methods[0].signature.kind {
        SignatureKind::Getter(n) => assert_eq!(n, "name"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_method_no_params() {
    let class = parse_class("class C { run() {} }");
    match &class.methods[0].signature.kind {
        SignatureKind::Method { name, params } => {
            assert_eq!(name, "run");
            assert!(params.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_method_with_params() {
    let class = parse_class("class C { add(a, b) {} }");
    match &class.methods[0].signature.kind {
        SignatureKind::Method { name, params } => {
            assert_eq!(name, "add");
            assert_eq!(params.len(), 2);
            assert_eq!(params[0].name, "a");
            assert_eq!(params[1].name, "b");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_setter() {
    let class = parse_class("class C { name=(v) {} }");
    match &class.methods[0].signature.kind {
        SignatureKind::Setter { name, param } => {
            assert_eq!(name, "name");
            assert_eq!(param.name, "v");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_subscript_getter() {
    let class = parse_class("class C { [i] { null } }");
    match &class.methods[0].signature.kind {
        SignatureKind::Subscript { params } => {
            assert_eq!(params.len(), 1);
            assert_eq!(params[0].name, "i");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_subscript_getter_multi() {
    let class = parse_class("class C { [a, b] { null } }");
    match &class.methods[0].signature.kind {
        SignatureKind::Subscript { params } => assert_eq!(params.len(), 2),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_subscript_setter() {
    let class = parse_class("class C { [i]=(v) {} }");
    match &class.methods[0].signature.kind {
        SignatureKind::SubscriptSetter {
            params,
            value_param,
        } => {
            assert_eq!(params.len(), 1);
            assert_eq!(value_param.name, "v");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_constructor() {
    let class = parse_class("class C { construct new(x) {} }");
    let m = &class.methods[0];
    assert!(m.is_constructor);
    match &m.signature.kind {
        SignatureKind::Initializer { name, params } => {
            assert_eq!(name, "new");
            assert_eq!(params.len(), 1);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_constructor_no_params() {
    let class = parse_class("class C { construct new() {} }");
    let m = &class.methods[0];
    assert!(m.is_constructor);
    match &m.signature.kind {
        SignatureKind::Initializer { name, params } => {
            assert_eq!(name, "new");
            assert!(params.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

// ── 2c  Operator overloads ──────────────────────────────────────────────────

macro_rules! test_binary_op_method {
    ($name:ident, $op:literal) => {
        #[test]
        fn $name() {
            let src = format!("class C {{ {}(other) {{ null }} }}", $op);
            let class = parse_class(&src);
            match &class.methods[0].signature.kind {
                SignatureKind::Method { name, params } => {
                    assert_eq!(name, $op);
                    assert_eq!(params.len(), 1);
                }
                other => panic!("{other:?}"),
            }
        }
    };
}

test_binary_op_method!(test_op_add, "+");
test_binary_op_method!(test_op_sub, "-");
test_binary_op_method!(test_op_mul, "*");
test_binary_op_method!(test_op_div, "/");
test_binary_op_method!(test_op_mod, "%");
test_binary_op_method!(test_op_lt, "<");
test_binary_op_method!(test_op_gt, ">");
test_binary_op_method!(test_op_lteq, "<=");
test_binary_op_method!(test_op_gteq, ">=");
test_binary_op_method!(test_op_eq, "==");
test_binary_op_method!(test_op_neq, "!=");
test_binary_op_method!(test_op_bitand, "&");
test_binary_op_method!(test_op_bitor, "|");
test_binary_op_method!(test_op_bitxor, "^");
test_binary_op_method!(test_op_lshift, "<<");
test_binary_op_method!(test_op_rshift, ">>");
test_binary_op_method!(test_op_range, "..");
test_binary_op_method!(test_op_range_inc, "...");

macro_rules! test_unary_op_method {
    ($name:ident, $op:literal) => {
        #[test]
        fn $name() {
            let src = format!("class C {{ {} {{ null }} }}", $op);
            let class = parse_class(&src);
            match &class.methods[0].signature.kind {
                SignatureKind::Getter(name) => assert_eq!(name, $op),
                other => panic!("{other:?}"),
            }
        }
    };
}

test_unary_op_method!(test_op_negate_unary, "-");
test_unary_op_method!(test_op_not_unary, "!");
test_unary_op_method!(test_op_bitnot_unary, "~");

// ── 2d  Static vs instance ──────────────────────────────────────────────────

#[test]
fn test_static_method() {
    let class = parse_class("class C { static create() {} }");
    let m = &class.methods[0];
    assert!(m.is_static);
    assert!(!m.is_foreign);
}

#[test]
fn test_static_getter() {
    let class = parse_class("class C { static count { 0 } }");
    let m = &class.methods[0];
    assert!(m.is_static);
    match &m.signature.kind {
        SignatureKind::Getter(n) => assert_eq!(n, "count"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_instance_method_not_static() {
    let class = parse_class("class C { run() {} }");
    assert!(!class.methods[0].is_static);
}

// ── 2e  Foreign methods and foreign classes ──────────────────────────────────

#[test]
fn test_foreign_method_no_body() {
    let class = parse_class("class C { foreign run() }");
    let m = &class.methods[0];
    assert!(m.is_foreign);
    assert!(m.body.is_none());
}

#[test]
fn test_foreign_static_getter() {
    let class = parse_class("class C { foreign static value }");
    let m = &class.methods[0];
    assert!(m.is_foreign);
    assert!(m.is_static);
    match &m.signature.kind {
        SignatureKind::Getter(n) => assert_eq!(n, "value"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_foreign_class_with_field_methods() {
    // The exact pattern from spark.wren that triggered the original OOM bug.
    let src = r"
foreign class _SparkApi {
    foreign static _version()
    foreign static _log(msg)
    foreign static _transportBpm()
    foreign static _transportIsPlaying()
    foreign static _projectName()
    foreign static _trackCount()
    foreign static _trackId(index)
    foreign static _sceneCount()
    foreign static _sceneId(index)
    foreign static _sceneName(index)
}
";
    let class = parse_class(src);
    assert!(class.is_foreign);
    assert_eq!(class.methods.len(), 10);
    for m in &class.methods {
        assert!(m.is_static && m.is_foreign);
        // Every method name should start with '_'
        match &m.signature.kind {
            SignatureKind::Method { name, .. } | SignatureKind::Getter(name) => {
                assert!(
                    name.starts_with('_'),
                    "method name should start with '_': {name}"
                );
            }
            other => panic!("unexpected signature: {other:?}"),
        }
    }
}

// ── 2f  Inheritance, empty class, many methods ──────────────────────────────

#[test]
fn test_class_with_superclass() {
    let class = parse_class("class Dog is Animal { }");
    assert_eq!(class.name, "Dog");
    assert!(class.superclass.is_some());
    match &class.superclass.as_ref().unwrap().kind {
        ExprKind::Variable(n) => assert_eq!(n, "Animal"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_brace_after_superclass_name_starts_the_class() {
    let class = parse_class("class A {\n  f(b) {\n    class I is b { g() { 1 } }\n  }\n}");
    let body = format!("{:?}", class.methods[0]);
    assert!(
        body.contains("superclass: Some(Expr { kind: Variable(\"b\")"),
        "{body}"
    );
}

#[test]
fn test_empty_class() {
    let class = parse_class("class Empty {}");
    assert_eq!(class.name, "Empty");
    assert!(class.methods.is_empty());
    assert!(!class.is_foreign);
}

#[test]
fn test_class_many_methods() {
    // 20 methods — confirms the parser loops correctly and doesn't drop any.
    let methods: String = (0..20).fold(String::new(), |mut s, i| {
        writeln!(s, "m{i}() {{}}").unwrap();
        s
    });
    let src = format!("class Big {{\n{methods}}}");
    let class = parse_class(&src);
    assert_eq!(class.methods.len(), 20);
}

#[test]
fn test_class_expression_body_method() {
    let class = parse_class("class C { value { 1 + 2 } }");
    let m = &class.methods[0];
    assert!(matches!(m.body, Some(MethodBody::Expression(_))));
}

#[test]
fn test_class_block_body_method() {
    let class = parse_class("class C { run() {\nvar x = 1\nreturn x\n} }");
    let m = &class.methods[0];
    assert!(matches!(m.body, Some(MethodBody::Block(_))));
}

// ════════════════════════════════════════════════════════════════════════════
// §3  Expressions
// ════════════════════════════════════════════════════════════════════════════

fn parse_expr(src: &str) -> wren_syntax::ast::Expr {
    // Wrap in a module-level var decl to parse the expression.
    let module = parse_ok(&format!("var xVal = {src}"));
    match &module.definitions[0].kind {
        DefinitionKind::Variable(v) => v.initializer.clone().expect("initializer"),
        other => panic!("expected Variable, got {other:?}"),
    }
}

// ── 3a  Literals ────────────────────────────────────────────────────────────

#[test]
fn test_lit_integer() {
    match parse_expr("42").kind {
        ExprKind::Number(n) => assert_eq!(n, 42.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_float() {
    match parse_expr("3.14").kind {
        #[allow(clippy::approx_constant)]
        ExprKind::Number(n) => assert!((n - 3.14_f64).abs() < 1e-10),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_hex() {
    match parse_expr("0xFF").kind {
        ExprKind::Number(n) => assert_eq!(n, 255.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_string() {
    match parse_expr("\"hello\"").kind {
        ExprKind::String(bytes) => assert_eq!(bytes, b"hello"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_true() {
    match parse_expr("true").kind {
        ExprKind::Bool(true) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_false() {
    match parse_expr("false").kind {
        ExprKind::Bool(false) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_lit_null() {
    assert!(matches!(parse_expr("null").kind, ExprKind::Null));
}

// ── 3b  String interpolation ────────────────────────────────────────────────

#[test]
fn test_interpolation_simple() {
    let e = parse_expr("\"hello %(name)!\"");
    match e.kind {
        ExprKind::Interpolation(parts) => {
            assert_eq!(parts.len(), 3);
            assert!(matches!(parts[0], InterpolationPart::String(_)));
            assert!(matches!(parts[1], InterpolationPart::Expr(_)));
            assert!(matches!(parts[2], InterpolationPart::String(_)));
        }
        other => panic!("{other:?}"),
    }
}

// ── 3c  Collections ─────────────────────────────────────────────────────────

#[test]
fn test_list_empty() {
    match parse_expr("[]").kind {
        ExprKind::List(items) => assert!(items.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_list_with_items() {
    match parse_expr("[1, 2, 3]").kind {
        ExprKind::List(items) => assert_eq!(items.len(), 3),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_map_empty() {
    match parse_expr("{}").kind {
        ExprKind::Map(entries) => assert!(entries.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_map_with_entries() {
    match parse_expr("{\"a\": 1, \"b\": 2}").kind {
        ExprKind::Map(entries) => assert_eq!(entries.len(), 2),
        other => panic!("{other:?}"),
    }
}

// ── 3d  Variable & field references ─────────────────────────────────────────

#[test]
fn test_variable_ref() {
    match parse_expr("myVar").kind {
        ExprKind::Variable(n) => assert_eq!(n, "myVar"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_field_ref() {
    // Inside a class method body, `_field` should parse as ExprKind::Field.
    let src = "class C { v { _field } }";
    let class = parse_class(src);
    let body = class.methods[0].body.as_ref().unwrap();
    match body {
        MethodBody::Expression(e) => match &e.kind {
            ExprKind::Field(n) => assert_eq!(n, "_field"),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_static_field_ref() {
    let src = "class C { v { __sf } }";
    let class = parse_class(src);
    let body = class.methods[0].body.as_ref().unwrap();
    match body {
        MethodBody::Expression(e) => match &e.kind {
            ExprKind::StaticField(n) => assert_eq!(n, "__sf"),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_this_expr() {
    let src = "class C { v { this } }";
    let class = parse_class(src);
    let body = class.methods[0].body.as_ref().unwrap();
    match body {
        MethodBody::Expression(e) => assert!(matches!(e.kind, ExprKind::This)),
        other => panic!("{other:?}"),
    }
}

// ── 3e  Unary operators ──────────────────────────────────────────────────────

#[test]
fn test_unary_negate() {
    match parse_expr("-5").kind {
        ExprKind::Unary {
            op: UnaryOp::Negate,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_unary_not() {
    match parse_expr("!true").kind {
        ExprKind::Unary {
            op: UnaryOp::Not, ..
        } => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_unary_bitnot() {
    match parse_expr("~0").kind {
        ExprKind::Unary {
            op: UnaryOp::BitwiseNot,
            ..
        } => {}
        other => panic!("{other:?}"),
    }
}

// ── 3f  Binary operators ─────────────────────────────────────────────────────

macro_rules! test_binary_expr {
    ($name:ident, $src:literal, $op:pat) => {
        #[test]
        fn $name() {
            match parse_expr($src).kind {
                ExprKind::Binary { op: $op, .. } => {}
                other => panic!("{other:?}"),
            }
        }
    };
}

test_binary_expr!(test_bin_add, "1 + 2", BinaryOp::Add);
test_binary_expr!(test_bin_sub, "1 - 2", BinaryOp::Subtract);
test_binary_expr!(test_bin_mul, "2 * 3", BinaryOp::Multiply);
test_binary_expr!(test_bin_div, "6 / 2", BinaryOp::Divide);
test_binary_expr!(test_bin_mod, "7 % 3", BinaryOp::Modulo);
test_binary_expr!(test_bin_eq, "a == b", BinaryOp::Equal);
test_binary_expr!(test_bin_neq, "a != b", BinaryOp::NotEqual);
test_binary_expr!(test_bin_lt, "a < b", BinaryOp::LessThan);
test_binary_expr!(test_bin_lteq, "a <= b", BinaryOp::LessEqual);
test_binary_expr!(test_bin_gt, "a > b", BinaryOp::GreaterThan);
test_binary_expr!(test_bin_gteq, "a >= b", BinaryOp::GreaterEqual);
test_binary_expr!(test_bin_bitand, "a & b", BinaryOp::BitwiseAnd);
test_binary_expr!(test_bin_bitor, "a | b", BinaryOp::BitwiseOr);
test_binary_expr!(test_bin_bitxor, "a ^ b", BinaryOp::BitwiseXor);
test_binary_expr!(test_bin_lshift, "a << b", BinaryOp::LeftShift);
test_binary_expr!(test_bin_rshift, "a >> b", BinaryOp::RightShift);
test_binary_expr!(test_bin_range, "1..5", BinaryOp::Range);
test_binary_expr!(test_bin_range_inc, "1...5", BinaryOp::RangeInclusive);

#[test]
fn test_precedence_mul_over_add() {
    // `1 + 2 * 3` should parse as `1 + (2 * 3)`, not `(1 + 2) * 3`.
    match parse_expr("1 + 2 * 3").kind {
        ExprKind::Binary {
            op: BinaryOp::Add,
            right,
            ..
        } => {
            assert!(matches!(
                right.kind,
                ExprKind::Binary {
                    op: BinaryOp::Multiply,
                    ..
                }
            ));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_precedence_comparison_over_equality() {
    // `a < b == c` → `(a < b) == c`
    match parse_expr("a < b == c").kind {
        ExprKind::Binary {
            op: BinaryOp::Equal,
            left,
            ..
        } => {
            assert!(matches!(
                left.kind,
                ExprKind::Binary {
                    op: BinaryOp::LessThan,
                    ..
                }
            ));
        }
        other => panic!("{other:?}"),
    }
}

// ── 3g  Logical & ternary ────────────────────────────────────────────────────

#[test]
fn test_logical_and() {
    assert!(matches!(
        parse_expr("a && b").kind,
        ExprKind::LogicalAnd { .. }
    ));
}

#[test]
fn test_logical_or() {
    assert!(matches!(
        parse_expr("a || b").kind,
        ExprKind::LogicalOr { .. }
    ));
}

#[test]
fn test_ternary() {
    assert!(matches!(
        parse_expr("a ? b : c").kind,
        ExprKind::Conditional { .. }
    ));
}

#[test]
fn test_is_operator() {
    assert!(matches!(parse_expr("x is Num").kind, ExprKind::Is { .. }));
}

// ── 3h  Method calls, subscript, setters ────────────────────────────────────

#[test]
fn test_dot_call_method() {
    match parse_expr("obj.method()").kind {
        ExprKind::DotCall { method, args, .. } => {
            assert_eq!(method, "method");
            assert!(args.as_ref().is_some_and(Vec::is_empty));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_dot_call_getter() {
    match parse_expr("obj.prop").kind {
        ExprKind::DotCall { method, args, .. } => {
            assert_eq!(method, "prop");
            assert!(args.is_none());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_dot_call_with_args() {
    match parse_expr("obj.add(1, 2)").kind {
        ExprKind::DotCall { method, args, .. } => {
            assert_eq!(method, "add");
            assert_eq!(args.as_ref().unwrap().len(), 2);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_setter_call() {
    match parse_expr("obj.prop = 5").kind {
        ExprKind::SetterCall { name, .. } => assert_eq!(name, "prop"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_subscript() {
    assert!(matches!(
        parse_expr("list[0]").kind,
        ExprKind::Subscript { .. }
    ));
}

#[test]
fn test_subscript_assign() {
    assert!(matches!(
        parse_expr("list[0] = 5").kind,
        ExprKind::SubscriptAssign { .. }
    ));
}

// ── 3i  Block arguments ──────────────────────────────────────────────────────

#[test]
fn test_block_arg_no_params() {
    // `list.each { body }` — block arg without parameter list
    match parse_expr("list.each { true }").kind {
        ExprKind::DotCall { block_arg, .. } => {
            assert!(block_arg.is_some());
            let ba = block_arg.unwrap();
            match ba.kind {
                ExprKind::BlockArg(b) => assert!(b.params.is_empty()),
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_block_arg_with_params() {
    match parse_expr("list.each {|x| x }").kind {
        ExprKind::DotCall { block_arg, .. } => {
            let ba = block_arg.unwrap();
            match ba.kind {
                ExprKind::BlockArg(b) => {
                    assert_eq!(b.params.len(), 1);
                    assert_eq!(b.params[0].name, "x");
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
}

// ── 3j  Super ───────────────────────────────────────────────────────────────

#[test]
fn test_super_named() {
    let src = "class Dog is Animal {\n  speak() {\n    super.speak()\n  }\n}";
    let class = parse_class(src);
    let body = class.methods[0].body.as_ref().unwrap();
    let defs = match body {
        MethodBody::Block(defs) => defs,
        other => panic!("{other:?}"),
    };
    match &defs[0].kind {
        DefinitionKind::Statement(stmt) => match &stmt.kind {
            StmtKind::Expression(e) => match &e.kind {
                ExprKind::Super(call) => {
                    assert_eq!(call.method.as_ref().unwrap().0, "speak");
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

// ── 3k  Assignment ───────────────────────────────────────────────────────────

#[test]
fn test_assign_variable() {
    parse_ok("var x = 1\nx = 2");
}

#[test]
fn test_assign_field_inside_class() {
    let src = "class C { set(v) {\n_field = v\n} }";
    let class = parse_class(src);
    let body = class.methods[0].body.as_ref().unwrap();
    let defs = match body {
        MethodBody::Block(defs) => defs,
        other => panic!("{other:?}"),
    };
    match &defs[0].kind {
        DefinitionKind::Statement(stmt) => match &stmt.kind {
            StmtKind::Expression(e) => match &e.kind {
                ExprKind::Assign {
                    target: AssignTarget::Field(n),
                    ..
                } => {
                    assert_eq!(n, "_field");
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// §4  Statements & control flow
// ════════════════════════════════════════════════════════════════════════════

fn parse_stmt(src: &str) -> wren_syntax::ast::Stmt {
    let module = parse_ok(src);
    match &module.definitions[0].kind {
        DefinitionKind::Statement(s) => s.clone(),
        other => panic!("expected Statement, got {other:?}"),
    }
}

#[test]
fn test_if_no_else() {
    match parse_stmt("if (true) {}").kind {
        StmtKind::If { else_branch, .. } => assert!(else_branch.is_none()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_if_with_else() {
    match parse_stmt("if (true) {} else {}").kind {
        StmtKind::If { else_branch, .. } => assert!(else_branch.is_some()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_while_loop() {
    match parse_stmt("while (true) {}").kind {
        StmtKind::While { .. } => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_for_loop() {
    match parse_stmt("for (x in list) {}").kind {
        StmtKind::For { variable, .. } => assert_eq!(variable, "x"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_for_loop_range() {
    // `for (i in 0...count)` — range expression as sequence
    match parse_stmt("for (i in 0...10) {}").kind {
        StmtKind::For {
            variable, sequence, ..
        } => {
            assert_eq!(variable, "i");
            assert!(matches!(
                sequence.kind,
                ExprKind::Binary {
                    op: BinaryOp::RangeInclusive,
                    ..
                }
            ));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_return_bare() {
    match parse_stmt("return").kind {
        StmtKind::Return(None) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_return_value() {
    match parse_stmt("return 42").kind {
        StmtKind::Return(Some(_)) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_break_stmt() {
    assert!(matches!(parse_stmt("break").kind, StmtKind::Break));
}

#[test]
fn test_continue_stmt() {
    assert!(matches!(parse_stmt("continue").kind, StmtKind::Continue));
}

#[test]
fn test_block_stmt() {
    let src = "{\nvar x = 1\nvar y = 2\n}";
    match parse_stmt(src).kind {
        StmtKind::Block(defs) => assert_eq!(defs.len(), 2),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_var_with_initializer() {
    let module = parse_ok("var x = 42");
    match &module.definitions[0].kind {
        DefinitionKind::Variable(v) => {
            assert_eq!(v.name, "x");
            assert!(v.initializer.is_some());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_var_without_initializer() {
    let module = parse_ok("var x");
    match &module.definitions[0].kind {
        DefinitionKind::Variable(v) => {
            assert_eq!(v.name, "x");
            assert!(v.initializer.is_none());
        }
        other => panic!("{other:?}"),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// §5  Imports & top-level declarations
// ════════════════════════════════════════════════════════════════════════════

fn parse_import(src: &str) -> wren_syntax::ast::ImportStmt {
    let module = parse_ok(src);
    match &module.definitions[0].kind {
        DefinitionKind::Import(i) => i.clone(),
        other => panic!("expected Import, got {other:?}"),
    }
}

#[test]
fn test_import_bare() {
    let i = parse_import("import \"module\"");
    assert_eq!(i.module_name, "module");
    assert!(i.variables.is_empty());
}

#[test]
fn test_import_for_single() {
    let i = parse_import("import \"module\" for Foo");
    assert_eq!(i.variables.len(), 1);
    assert_eq!(i.variables[0].name, "Foo");
    assert!(i.variables[0].alias.is_none());
}

#[test]
fn test_import_for_multiple() {
    let i = parse_import("import \"module\" for A, B, C");
    assert_eq!(i.variables.len(), 3);
}

#[test]
fn test_import_with_alias() {
    let i = parse_import("import \"module\" for Foo as Bar");
    assert_eq!(i.variables[0].name, "Foo");
    assert_eq!(i.variables[0].alias.as_deref(), Some("Bar"));
}

#[test]
fn test_multiple_top_level_definitions() {
    let src = r#"
import "io" for File
var count = 0
class Foo {}
class Bar is Foo {}
"#;
    let module = parse_ok(src);
    assert_eq!(module.definitions.len(), 4);
    assert!(matches!(
        module.definitions[0].kind,
        DefinitionKind::Import(_)
    ));
    assert!(matches!(
        module.definitions[1].kind,
        DefinitionKind::Variable(_)
    ));
    assert!(matches!(
        module.definitions[2].kind,
        DefinitionKind::Class(_)
    ));
    assert!(matches!(
        module.definitions[3].kind,
        DefinitionKind::Class(_)
    ));
}

// ════════════════════════════════════════════════════════════════════════════
// §6  Attributes
// ════════════════════════════════════════════════════════════════════════════

use wren_syntax::ast::{AttributeKind, AttributeValue};

#[test]
fn test_attribute_simple_no_value() {
    let module = parse_ok("#doc\nclass C {}");
    let attr = &module.definitions[0].attributes[0];
    assert!(!attr.is_runtime);
    match &attr.kind {
        AttributeKind::Simple { key, value } => {
            assert_eq!(key, "doc");
            assert!(value.is_none());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_attribute_simple_with_string_value() {
    let module = parse_ok("#doc = \"hello\"\nclass C {}");
    let attr = &module.definitions[0].attributes[0];
    match &attr.kind {
        AttributeKind::Simple { key, value } => {
            assert_eq!(key, "doc");
            assert!(matches!(value, Some(AttributeValue::String(_))));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_attribute_runtime() {
    // Put the attribute on line 2 to avoid the shebang special-case
    // (`#!` at line 1 col 1 is skipped as a shebang comment).
    let module = parse_ok("// comment\n#!serialise\nclass C {}");
    assert!(module.definitions[0].attributes[0].is_runtime);
}

#[test]
fn test_attribute_grouped() {
    let module = parse_ok("#meta(since = \"1.0\", stable = true)\nclass C {}");
    let attr = &module.definitions[0].attributes[0];
    match &attr.kind {
        AttributeKind::Group { group, entries } => {
            assert_eq!(group, "meta");
            assert_eq!(entries.len(), 2);
        }
        other => panic!("{other:?}"),
    }
}

// ════════════════════════════════════════════════════════════════════════════
// §7  Error recovery
// ════════════════════════════════════════════════════════════════════════════

/// Regression: unknown token in class body must *not* infinite loop.
/// The Field/StaticField fix also added an advance() guard in class_declaration.
/// This test verifies that a completely unknown token is handled gracefully.
#[test]
fn test_class_body_unknown_token_no_infinite_loop() {
    // Use a timeout to catch infinite loops. Since tests run synchronously we
    // can't add a timer easily, but if this test completes it proves no loop.
    // `@` is not a valid Wren token so `class_method()` will return None.
    let result = parse("class C { @ }");
    // The partial AST should still be returned and not be empty.
    assert!(!result.module.definitions.is_empty());
}

/// Multiple errors produce multiple diagnostics (panic mode doesn't swallow all).
#[test]
fn test_partial_ast_on_error() {
    // `@` produces a lexer Error token — the defensive advance in class_declaration
    // uses a raw single-step skip so it doesn't accidentally consume `}` too.
    // After the class closes, `var x = 1` is parsed as a normal top-level definition.
    let result = parse("class C { @ }\nvar x = 1");
    assert!(
        !result.diagnostics.is_empty(),
        "should have an error for '@'"
    );
    let has_var = result
        .module
        .definitions
        .iter()
        .any(|d| matches!(d.kind, DefinitionKind::Variable(_)));
    assert!(
        has_var,
        "partial AST should include the var after the errored class"
    );
}

/// A missing closing brace should produce an error, not hang.
#[test]
fn test_unclosed_class_produces_error() {
    let result = parse("class C {");
    assert!(!result.diagnostics.is_empty());
}

/// A class with only a comment (empty body) should parse cleanly.
#[test]
fn test_class_with_only_comment() {
    parse_ok("class C {\n// just a comment\n}");
}

// ════════════════════════════════════════════════════════════════════════════
// §8  Snapshot / golden tests against real source files
// ════════════════════════════════════════════════════════════════════════════

// ════════════════════════════════════════════════════════════════════════════
// §9  parse_expression — single-expression entry point
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn parse_expression_parses_a_binary_expr() {
    use wren_syntax::parser::parse_expression;
    let e = parse_expression("a + b").expect("parses");
    assert!(matches!(e.kind, ExprKind::Binary { .. }));
}

#[test]
fn parse_expression_rejects_trailing_garbage_and_statements() {
    use wren_syntax::parser::parse_expression;
    assert!(parse_expression("a + ").is_err());
    assert!(parse_expression("var x = 1").is_err());
}

/// Parse wren_core.wren (the Wren standard library) — should have zero diagnostics.
#[test]
fn test_snapshot_wren_core_wren() {
    let src = include_str!("../../../ext/wren/src/vm/wren_core.wren");
    let result = parse(src);
    assert!(
        result.diagnostics.is_empty(),
        "wren_core.wren should parse without errors: {:#?}",
        result.diagnostics,
    );
    // Should contain multiple classes
    let class_count = result
        .module
        .definitions
        .iter()
        .filter(|d| matches!(d.kind, DefinitionKind::Class(_)))
        .count();
    assert!(
        class_count >= 5,
        "wren_core.wren should contain at least 5 classes, got {class_count}"
    );
}

/// Everything that walks the tree recurses, so its depth has to be bounded.
#[test]
fn too_deeply_nested_code_is_one_error() {
    const N: usize = 100_000;
    let cases = [
        ("paren", format!("{}1{}", "(".repeat(N), ")".repeat(N))),
        ("unary", format!("{}1", "-".repeat(N))),
        ("list", format!("{}1{}", "[".repeat(N), "]".repeat(N))),
        (
            "map",
            format!("var a = {}1{}", "{1:".repeat(N), "}".repeat(N)),
        ),
        ("binary", format!("1{}", "+1".repeat(N))),
        ("getter", format!("1{}", ".abs".repeat(N))),
        ("subscript", format!("a{}", "[1]".repeat(N))),
        ("logical", format!("1{}", " && 1".repeat(N))),
        ("conditional", format!("{}1", "1 ? 1 : ".repeat(N))),
        (
            "argument",
            format!("{}1{}", "a.b(".repeat(N), ")".repeat(N)),
        ),
        ("else if", format!("if (a) 1{}", " else if (a) 1".repeat(N))),
        ("while", format!("{}1", "while (a) ".repeat(N))),
        (
            "block",
            format!("{}1\n{}", "{\n".repeat(N), "}\n".repeat(N)),
        ),
        (
            "closure",
            format!("{}1{}", "Fn.new {".repeat(N), "}".repeat(N)),
        ),
        (
            "class",
            format!(
                "{}1\n{}",
                "class A {\nf() {\n".repeat(N),
                "}\n}\n".repeat(N)
            ),
        ),
        // Neither the inner chain nor the outer one is too deep by itself.
        (
            "sum of chains",
            format!("({}){}", ["1"; 700].join("+"), "+1".repeat(700)),
        ),
    ];
    for (name, source) in cases {
        let messages: Vec<_> = parse(&source)
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect();
        assert_eq!(messages, ["Code is nested too deeply."], "{name}");
    }
}

#[test]
fn long_but_reasonable_code_is_not_too_deep() {
    let sources = [
        format!("var a = 1{}", " +\n 1".repeat(900)),
        format!("var a = 1{}", ".abs".repeat(900)),
        format!("{}1{}", "(".repeat(280), ")".repeat(280)),
        format!("if (a) 1{}", " else if (a) 1".repeat(300)),
        format!("{}1{}", "Fn.new {".repeat(100), "}".repeat(100)),
        // Siblings do not add up.
        format!("var a = [{}]", vec!["(1 + 2).abs"; 20_000].join(",")),
        "a.b(1)\n".repeat(20_000),
    ];
    for source in sources {
        let diagnostics = parse(&source).diagnostics;
        assert!(diagnostics.is_empty(), "{:?}", &diagnostics[..1]);
    }
}

#[test]
fn newlines_that_upstream_allows() {
    let sources = [
        "\"%(\na.b\n) c %(\nd\n)\"",
        "a\n.b\n.c",
        "class A {\nfoo {\nbar =\n1\n}\n}",
    ];
    for source in sources {
        assert!(parse(source).diagnostics.is_empty(), "{source}");
    }
    assert!(!parse("a\n..b").diagnostics.is_empty());
}

#[test]
fn fields_of_other_objects_are_errors() {
    for source in ["a._b", "a.__b", "a._b = 1", "a._b.c", "a._b { 1 }"] {
        let diagnostics = parse(source).diagnostics;
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
        assert_eq!(diagnostics[0].message, "Expected method name after '.'");
    }
    // A method with such a name, which this parser allows.
    parse_ok("a._b()\na.__b(1)");
}
