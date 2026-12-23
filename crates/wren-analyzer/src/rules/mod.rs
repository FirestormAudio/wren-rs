//! Analysis rules / lint passes.
//!
//! Each rule walks the AST and appends diagnostics.

mod attributes;
mod classes;
mod context;
mod fields;
mod flow;
mod limits;
mod scope;

use alloc::vec::Vec;

use wren_syntax::parser::ParseResult;
use wren_syntax::visitor::SyntaxVisitor;

use crate::index::SymbolIndex;
use crate::AnalyzerDiagnostic;

// ---- Wren limits (matching the C compiler) ----

/// Maximum number of parameters a method can have.
const MAX_PARAMETERS: usize = 16;
/// Maximum number of instance fields a class can have.
const MAX_FIELDS: usize = 255;
/// Maximum number of local variables per scope.
const MAX_LOCALS: usize = 256;
/// Maximum length of a variable name.
const MAX_VARIABLE_NAME: usize = 64;
/// Maximum length of a method name.
const MAX_METHOD_NAME: usize = 64;

/// Run all analysis passes on raw source code.
///
/// Returns parse diagnostics plus analyzer diagnostics.
pub fn analyze(source: &str) -> Vec<AnalyzerDiagnostic> {
    let result = wren_syntax::parser::parse(source);
    let index = SymbolIndex::build(&result.module);
    analyze_parsed(&result, &index)
}

/// Like [`analyze`], for code that was already parsed and indexed.
pub fn analyze_parsed(result: &ParseResult, index: &SymbolIndex) -> Vec<AnalyzerDiagnostic> {
    // Convert parse diagnostics
    let mut diagnostics: Vec<AnalyzerDiagnostic> = result
        .diagnostics
        .iter()
        .map(|d| AnalyzerDiagnostic {
            message: d.message.clone(),
            span: d.span,
            severity: d.severity,
            related: None,
        })
        .collect();

    // Pass 1: Redeclared and unused variables
    diagnostics.extend(scope::check(index));

    // Pass 2: Context checks (this/super/break/continue/field/return)
    let mut ctx_checker = context::ContextChecker::new();
    ctx_checker.visit_module(&result.module);
    diagnostics.extend(ctx_checker.diagnostics);

    // Pass 3: Class-level checks (dup methods, field count, foreign fields, inheritance)
    let mut cls_checker = classes::ClassChecker::new();
    cls_checker.visit_module(&result.module);
    diagnostics.extend(cls_checker.diagnostics);

    // Pass 4: Limit enforcement (param count, name lengths, scope size)
    let mut lim_checker = limits::LimitChecker::new();
    lim_checker.visit_module(&result.module);
    diagnostics.extend(lim_checker.diagnostics);

    // Pass 5: Unreachable code + constant conditions
    let mut flow_checker = flow::FlowChecker::new();
    flow_checker.visit_module(&result.module);
    diagnostics.extend(flow_checker.diagnostics);

    // Pass 6: Attribute placement
    let mut attr_checker = attributes::AttributeChecker::new();
    attr_checker.visit_module(&result.module);
    diagnostics.extend(attr_checker.diagnostics);

    // Pass 7: Unused field detection
    let mut field_checker = fields::UnusedFieldChecker::new();
    field_checker.visit_module(&result.module);
    diagnostics.extend(field_checker.diagnostics);

    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use wren_syntax::ast::Severity;

    fn errors(src: &str) -> Vec<AnalyzerDiagnostic> {
        analyze(src)
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    fn warnings(src: &str) -> Vec<AnalyzerDiagnostic> {
        analyze(src)
            .into_iter()
            .filter(|d| d.severity == Severity::Warning || d.severity == Severity::Hint)
            .collect()
    }

    // ---- Context checks ----

    #[test]
    fn test_break_outside_loop() {
        let diags = analyze("break");
        assert!(diags.iter().any(|d| d.message.contains("break")));
    }

    #[test]
    fn test_continue_outside_loop() {
        let diags = analyze("continue");
        assert!(diags.iter().any(|d| d.message.contains("continue")));
    }

    #[test]
    fn test_this_outside_class() {
        let diags = analyze("this");
        assert!(diags.iter().any(|d| d.message.contains("this")));
    }

    #[test]
    fn test_field_outside_class() {
        let diags = analyze("_field");
        assert!(diags.iter().any(|d| d.message.contains("field")));
    }

    #[test]
    fn test_break_inside_loop_ok() {
        let diags = analyze("while (true) {\n  break\n}");
        let break_diags: Vec<_> = diags
            .iter()
            .filter(|d| d.message.contains("break") && d.severity == Severity::Error)
            .collect();
        assert!(
            break_diags.is_empty(),
            "Unexpected break errors: {break_diags:?}"
        );
    }

    #[test]
    fn test_return_value_in_constructor() {
        let diags = analyze("class Foo {\n  construct new() {\n    return 42\n  }\n}");
        assert!(diags.iter().any(|d| d.message.contains("constructor")));
    }

    #[test]
    fn test_valid_code_no_errors() {
        let diags = analyze("var x = 1 + 2");
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "Unexpected errors: {errs:?}");
    }

    // ---- Unused variable / import checks ----

    #[test]
    fn test_unused_local_variable() {
        let w = warnings("class Foo {\n  bar() {\n    var x = 1\n  }\n}");
        assert!(
            w.iter().any(|d| d.message.contains("'x' is never used")),
            "Expected unused local warning: {w:?}"
        );
    }

    #[test]
    fn test_used_local_no_warning() {
        let w = warnings("class Foo {\n  bar() {\n    var x = 1\n    System.print(x)\n  }\n}");
        assert!(
            !w.iter().any(|d| d.message.contains("'x'")),
            "Did not expect warning about x: {w:?}"
        );
    }

    #[test]
    fn test_underscore_prefix_suppresses_warning() {
        let w = warnings("class Foo {\n  bar() {\n    var _unused = 1\n  }\n}");
        assert!(
            !w.iter().any(|d| d.message.contains("_unused")),
            "Underscore should suppress warning: {w:?}"
        );
    }

    #[test]
    fn test_unused_parameter() {
        let w = warnings("class Foo {\n  bar(x) { 1 }\n}");
        assert!(
            w.iter().any(|d| d.message.contains("'x' is never used")),
            "Expected unused param hint: {w:?}"
        );
    }

    #[test]
    fn locals_used_in_methods_are_used() {
        for body in ["x", "x = 1", "Fn.new { x }"] {
            let found = analyze(&format!("class A {{\n  foo(x) {{ {body} }}\n}}"));
            assert!(found.is_empty(), "{body}: {found:?}");
        }
    }

    #[test]
    fn module_variables_follow_the_rules_of_the_compiler() {
        let errors = |source: &str| {
            let diagnostics = analyze(source);
            let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error);
            errors.count()
        };
        for source in [
            "var System = 1\nSystem",
            "class List {}",
            "Fn.new { a }\nvar a = 1",
            "var a = Fn.new { a }",
        ] {
            assert_eq!(errors(source), 1, "{source}");
        }
        for source in [
            "{\n  var List = 1\n  List\n}",
            "Fn.new { A }\nvar A = 1",
            "var A = Fn.new { A }",
            "var a = 1\nFn.new { a }",
            "class a {\n  static b { a }\n}",
            "class A {\n  b { c }\n  c { 1 }\n}\nvar c = 1\nc",
        ] {
            assert_eq!(errors(source), 0, "{source}");
        }
    }

    #[test]
    fn redeclaring_a_module_variable_is_an_error() {
        assert_eq!(errors("var x = 1\nvar x = x").len(), 1);
        assert_eq!(errors("class A {}\nimport \"a\" for A").len(), 1);
        assert_eq!(errors("var x = 1\n{\n  var x = x\n}").len(), 0);
    }

    #[test]
    fn this_in_a_static_method_is_the_class() {
        assert_eq!(errors("class A {\n  static a { this.b }\n}").len(), 0);
    }

    #[test]
    fn test_unused_import() {
        let w = warnings("import \"math\" for Math");
        assert!(
            w.iter()
                .any(|d| d.message.contains("Import 'Math' is never used")),
            "Expected unused import warning: {w:?}"
        );
    }

    // ---- Duplicate method checks ----

    #[test]
    fn test_duplicate_method() {
        let e = errors("class Foo {\n  bar() { 1 }\n  bar() { 2 }\n}");
        assert!(
            e.iter().any(|d| d.message.contains("already defines")),
            "Expected duplicate method error: {e:?}"
        );
    }

    #[test]
    fn test_duplicate_static_method() {
        let e = errors("class Foo {\n  static baz { 1 }\n  static baz { 2 }\n}");
        assert!(
            e.iter()
                .any(|d| d.message.contains("already defines a static")),
            "Expected dup static method error: {e:?}"
        );
    }

    #[test]
    fn test_same_name_instance_and_static_ok() {
        // Instance and static methods with the same name are allowed
        let e = errors("class Foo {\n  bar { 1 }\n  static bar { 2 }\n}");
        assert!(
            !e.iter().any(|d| d.message.contains("already defines")),
            "Instance and static same name should be ok: {e:?}"
        );
    }

    // ---- Self-inheritance ----

    #[test]
    fn test_self_inheritance() {
        let e = errors("class Foo is Foo {}");
        assert!(
            e.iter()
                .any(|d| d.message.contains("cannot inherit from itself")),
            "Expected self-inheritance error: {e:?}"
        );
    }

    // ---- Foreign class fields ----

    #[test]
    fn test_foreign_class_field_usage() {
        let e = errors("foreign class Foo {\n  bar() { _x }\n}");
        assert!(
            e.iter().any(|d| d
                .message
                .contains("Cannot define fields in a foreign class")),
            "Expected foreign field error: {e:?}"
        );
    }

    // ---- Too many parameters ----

    #[test]
    fn test_too_many_parameters() {
        let params = (0..17)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let src = format!("class Foo {{\n  bar({params}) {{ 1 }}\n}}");
        let e = errors(&src);
        assert!(
            e.iter().any(|d| d.message.contains("more than 16")),
            "Expected too many params error: {e:?}"
        );
    }

    #[test]
    fn test_sixteen_params_ok() {
        let params = (0..16)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let src = format!("class Foo {{\n  bar({params}) {{ 1 }}\n}}");
        let e = errors(&src);
        assert!(
            !e.iter().any(|d| d.message.contains("parameters")),
            "16 params should be ok: {e:?}"
        );
    }

    // ---- Variable name length ----

    #[test]
    fn test_variable_name_too_long() {
        let long_name = "x".repeat(65);
        let src = format!("var {long_name} = 1");
        let e = errors(&src);
        assert!(
            e.iter()
                .any(|d| d.message.contains("cannot be longer than 64")),
            "Expected name too long error: {e:?}"
        );
    }

    // ---- Unreachable code ----

    #[test]
    fn test_unreachable_after_return() {
        let w = warnings("class Foo {\n  bar() {\n    return 1\n    var x = 2\n  }\n}");
        assert!(
            w.iter().any(|d| d.message.contains("Unreachable")),
            "Expected unreachable code warning: {w:?}"
        );
    }

    #[test]
    fn test_no_unreachable_without_return() {
        let w = warnings("class Foo {\n  bar() {\n    var x = 1\n    var y = 2\n  }\n}");
        assert!(
            !w.iter().any(|d| d.message.contains("Unreachable")),
            "Should not warn about reachable code: {w:?}"
        );
    }

    // ---- Constant conditions ----

    #[test]
    fn test_constant_true_if() {
        let w = warnings("if (true) { 1 }");
        assert!(
            w.iter().any(|d| d.message.contains("always true")),
            "Expected constant true warning: {w:?}"
        );
    }

    #[test]
    fn test_constant_false_while() {
        let w = warnings("while (false) { 1 }");
        assert!(
            w.iter().any(|d| d.message.contains("always false")),
            "Expected constant false warning: {w:?}"
        );
    }

    #[test]
    fn test_while_true_no_warning() {
        // `while (true)` is intentional infinite loop pattern
        let w = warnings("while (true) {\n  break\n}");
        assert!(
            !w.iter().any(|d| d.message.contains("always")),
            "Should not warn about while(true): {w:?}"
        );
    }

    // ---- Too many fields ----

    #[test]
    fn test_many_fields_ok() {
        // 255 fields should be fine
        let fields: Vec<_> = (0..255).map(|i| format!("_f{i}")).collect();
        let getters = fields
            .iter()
            .map(|f| format!("  get{f} {{ {f} }}"))
            .collect::<Vec<_>>()
            .join("\n");
        let src = format!("class Foo {{\n{getters}\n}}");
        let e = errors(&src);
        assert!(
            !e.iter().any(|d| d.message.contains("instance fields")),
            "255 fields should be ok: {e:?}"
        );
    }

    // ---- Static constructor ----

    #[test]
    fn test_static_constructor_error() {
        let e = errors("class Foo {\n  static construct new() { 1 }\n}");
        assert!(
            e.iter()
                .any(|d| d.message.contains("constructor cannot be static")),
            "Expected static constructor error: {e:?}"
        );
    }

    // ---- Block arg param count ----

    #[test]
    fn test_block_arg_too_many_params() {
        let params = (0..17)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let src = format!("var f = Fn.new {{|{params}| 1 }}");
        let e = errors(&src);
        assert!(
            e.iter().any(|d| d.message.contains("Block arguments")),
            "Expected block arg param limit error: {e:?}"
        );
    }

    #[test]
    fn test_block_arg_sixteen_params_ok() {
        let params = (0..16)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let src = format!("var f = Fn.new {{|{params}| 1 }}");
        let e = errors(&src);
        assert!(
            !e.iter().any(|d| d.message.contains("Block arguments")),
            "16 block arg params should be ok: {e:?}"
        );
    }

    // ---- Super without arg list in constructor ----

    #[test]
    fn test_super_without_args_in_constructor() {
        let src = "class Bar {}\nclass Foo is Bar {\n  construct new() {\n    super\n  }\n}";
        let e = errors(src);
        assert!(
            e.iter()
                .any(|d| d.message.contains("must have an argument list")),
            "Expected super arg list error: {e:?}"
        );
    }

    #[test]
    fn test_super_with_args_in_constructor_ok() {
        let src = "class Bar {\n  construct new() {}\n}\nclass Foo is Bar {\n  construct new() {\n    super.new()\n  }\n}";
        let e = errors(src);
        assert!(
            !e.iter()
                .any(|d| d.message.contains("must have an argument list")),
            "super.new() should be ok: {e:?}"
        );
    }

    // ---- Constant ternary condition ----

    #[test]
    fn test_constant_true_ternary() {
        let w = warnings("var x = true ? 1 : 2");
        assert!(
            w.iter().any(|d| d.message.contains("always true")),
            "Expected constant true ternary warning: {w:?}"
        );
    }

    #[test]
    fn test_constant_false_ternary() {
        let w = warnings("var x = false ? 1 : 2");
        assert!(
            w.iter().any(|d| d.message.contains("always false")),
            "Expected constant false ternary warning: {w:?}"
        );
    }

    // ---- Null condition ----

    #[test]
    fn test_null_condition_if() {
        let w = warnings("if (null) { 1 }");
        assert!(
            w.iter().any(|d| d.message.contains("null")),
            "Expected null condition warning: {w:?}"
        );
    }

    #[test]
    fn test_null_condition_while() {
        let w = warnings("while (null) { 1 }");
        assert!(
            w.iter().any(|d| d.message.contains("null")),
            "Expected null while warning: {w:?}"
        );
    }

    #[test]
    fn test_null_condition_ternary() {
        let w = warnings("var x = null ? 1 : 2");
        assert!(
            w.iter().any(|d| d.message.contains("null")),
            "Expected null ternary warning: {w:?}"
        );
    }

    // ---- Attribute placement ----

    #[test]
    fn test_attribute_on_class_ok() {
        let e = errors("#doc\nclass Foo {}");
        assert!(
            !e.iter().any(|d| d.message.contains("Attributes")),
            "Attribute on class should be ok: {e:?}"
        );
    }

    #[test]
    fn test_attribute_on_variable() {
        let e = errors("#doc\nvar x = 1");
        assert!(
            e.iter()
                .any(|d| d.message.contains("Attributes can only be specified")),
            "Expected attribute placement error: {e:?}"
        );
    }

    // ---- Unused fields ----

    #[test]
    fn test_field_written_but_never_read() {
        let w = warnings("class Foo {\n  bar() {\n    _x = 1\n  }\n}");
        assert!(
            w.iter()
                .any(|d| d.message.contains("written but never read")),
            "Expected unused write-only field warning: {w:?}"
        );
    }

    #[test]
    fn test_field_read_but_never_written() {
        let w = warnings("class Foo {\n  bar() { _x }\n}");
        assert!(
            w.iter()
                .any(|d| d.message.contains("read but never written")),
            "Expected read-only field warning: {w:?}"
        );
    }

    #[test]
    fn test_field_read_and_written_ok() {
        let w = warnings("class Foo {\n  bar() {\n    _x = 1\n  }\n  baz() { _x }\n}");
        assert!(
            !w.iter().any(|d| d.message.contains("_x")),
            "Field both read and written should be ok: {w:?}"
        );
    }
}
