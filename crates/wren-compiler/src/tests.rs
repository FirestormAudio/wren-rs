//! Compiler tests
//!
//! Uses a lightweight `TestContext` that implements `CompilationContext`
//! without requiring any VM.

use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use hashbrown::HashMap;

use super::*;
use crate::pools::{FunctionPool, StringPool};
use crate::value::Value;
use crate::CompilationContext;

/// Lightweight compilation context for compiler unit tests.
///
/// Provides string/function pool interning and symbol tracking without any VM.
struct TestContext {
    strings: RefCell<StringPool>,
    functions: RefCell<FunctionPool>,
    symbols: RefCell<HashMap<String, u32>>,
    variables: RefCell<HashMap<String, usize>>,
    debug: bool,
    max_nesting: usize,
}

impl TestContext {
    fn new() -> Self {
        Self {
            strings: RefCell::new(StringPool::new()),
            functions: RefCell::new(FunctionPool::new()),
            symbols: RefCell::default(),
            variables: RefCell::default(),
            debug: false,
            max_nesting: Limits::default().nesting,
        }
    }
}

impl CompilationContext for TestContext {
    fn new_string(&self, s: &str) -> Value {
        self.strings.borrow_mut().intern_value(s)
    }

    fn new_string_from_bytes(&self, bytes: Vec<u8>) -> Value {
        self.strings.borrow_mut().intern_bytes_value(bytes)
    }

    fn store_function(&self, function: ObjFunction) -> Value {
        let id = self.functions.borrow_mut().store(function);
        Value::Function(id)
    }

    fn intern_method(&self, name: &str) -> u32 {
        let mut symbols = self.symbols.borrow_mut();
        let next = symbols.len() as u32;
        *symbols.entry_ref(name).or_insert(next)
    }

    fn find_module_variable(&self, name: &str) -> Option<usize> {
        self.variables.borrow().get(name).copied()
    }

    fn module_variable_count(&self) -> usize {
        self.variables.borrow().len()
    }

    fn define_module_variable(&self, name: &str) -> usize {
        let mut variables = self.variables.borrow_mut();
        let next = variables.len();
        *variables.entry_ref(name).or_insert(next)
    }

    fn init_module_variables(&self, _count: usize) {}

    fn module_name(&self) -> String {
        String::from("main")
    }

    fn records_debug_info(&self) -> bool {
        self.debug
    }

    fn max_nesting(&self) -> usize {
        self.max_nesting
    }
}

fn compile(ctx: &TestContext, source: &str) -> (Vec<Instruction>, Vec<Value>) {
    let function = Compiler::compile(ctx, source).unwrap().function;
    (function.instructions, function.constants)
}

#[test]
fn test_compiler_number_literal() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "42\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_boolean_literals() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "true\n");
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());

    let (bytecode, constants) = compile(&ctx, "false\n");
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());

    let (bytecode, constants) = compile(&ctx, "null\n");
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_grouping() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "(42)\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_var_declaration() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "var x = 42\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_var_reference() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "var x = 10\nx\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(10.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_return_statement() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "return 42\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_expression_statement() {
    let ctx = TestContext::new();
    let (bytecode, _) = compile(&ctx, "42\n");

    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_block() {
    let ctx = TestContext::new();
    let (bytecode, constants) = compile(&ctx, "{\nvar x = 5\n}\n");

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(5.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_scope() {
    let ctx = TestContext::new();
    let code = "{\nvar x = 1\n{\nvar y = 2\n}\n}\n";
    let (bytecode, constants) = compile(&ctx, code);

    assert_eq!(constants.len(), 2);
    assert!(!bytecode.is_empty());
}

#[test]
fn emits_class_field_names() {
    let ctx = TestContext {
        debug: true,
        ..TestContext::new()
    };
    // Pre-register "Object" as a core variable so the class superclass lookup succeeds.
    ctx.define_module_variable("Object");
    let src = "class Point {\n  construct new(x, y) {\n    _x = x\n    _y = y\n  }\n}\n";
    let classes = Compiler::compile(&ctx, src).unwrap().debug_classes;

    let point = classes
        .iter()
        .find(|c| c.name == "Point")
        .expect("Point class emitted");
    assert!(
        point.fields.contains(&"_x".to_string()),
        "fields: {:?}",
        point.fields
    );
    assert!(
        point.fields.contains(&"_y".to_string()),
        "fields: {:?}",
        point.fields
    );
}

#[test]
fn emits_debug_locals_for_block_locals() {
    let ctx = TestContext {
        debug: true,
        ..TestContext::new()
    };
    let src = "{\n  var a = 1\n  var b = 2\n}\n";
    let debug_locals = Compiler::compile(&ctx, src).unwrap().function.debug_locals;

    let names: Vec<&str> = debug_locals.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"a"), "expected local `a`, got {names:?}");
    assert!(names.contains(&"b"), "expected local `b`, got {names:?}");
    for d in &debug_locals {
        assert!(d.start <= d.end, "range inverted for {}", d.name);
    }
}

fn max_slots(source: &str) -> i32 {
    let ctx = TestContext::new();
    Compiler::compile(&ctx, source).unwrap().function.max_slots
}

#[test]
fn max_slots_covers_the_deepest_point() {
    // The receiver, and the values the module ends with.
    assert_eq!(max_slots(""), 3);
    assert_eq!(max_slots("1 + (2 + (3 + 4))"), 5);
    // Nothing is left on the stack by any of these.
    assert_eq!(
        max_slots("import \"m\" for A, B, C, D\n1 + (2 + (3 + 4))"),
        5
    );
    // The locals are still there after the `break`.
    assert_eq!(
        max_slots("while (true) {\nvar a = 1\nvar b = 2\nif (a) break\n1 + (2 + 3)\n}"),
        6
    );
}

#[test]
fn jumps_are_limited_by_encoded_size() {
    let errors = |source: &str| errors_in(&TestContext::new(), source);
    let too_far = |line| vec![(line, "Too much code to jump over.".to_string())];

    // `null` as a statement takes two bytes, and the jump over `else` three.
    let body = |n: usize| "null\n".repeat(n);
    let if_else = |n| format!("if (true) {{\n{}}} else {{\n1\n}}", body(n));
    assert_eq!(errors(&if_else(32_766)), vec![]);
    assert_eq!(errors(&if_else(32_767)), too_far(32_769));

    // The jump back also covers `true` and the jump out of the loop.
    let with_break = |n| format!("while (true) {{\nbreak\n{}}}", body(n));
    assert_eq!(errors(&with_break(32_762)), vec![]);
    assert_eq!(errors(&with_break(32_763)), too_far(32_766));
}

/// The errors and their lines.
fn errors_in(ctx: &TestContext, source: &str) -> Vec<(usize, String)> {
    match Compiler::compile(ctx, source) {
        Ok(_) => Vec::new(),
        Err(error) => error
            .diagnostics
            .iter()
            .map(|d| (error.line(d), d.message.clone()))
            .collect(),
    }
}

fn repeat(count: usize, part: impl Fn(usize) -> String) -> String {
    (0..count).map(part).collect()
}

fn variables(prefix: &str, count: usize) -> String {
    repeat(count, |i| format!("var {prefix}{i}\n"))
}

#[test]
fn modules_have_at_most_65536_variables() {
    let too_many = |line| vec![(line, "Too many module variables defined.".to_string())];
    // Like upstream, a full module can't even define a variable it has used.
    let cases = [
        ("var B", 65_535),
        ("import \"m\" for B", 65_535),
        ("B\nvar B", 65_534),
        ("B = 1\nvar B", 65_534),
    ];
    for (last, most) in cases {
        let source = |count| format!("{}{last}", variables("A", count));
        assert_eq!(errors_in(&TestContext::new(), &source(most)), vec![]);
        let errors = errors_in(&TestContext::new(), &source(most + 1));
        assert_eq!(errors, too_many(65_537), "{last}");
    }
    let uses = "A\n".repeat(3) + &variables("B", 65_535) + "C";
    assert_eq!(errors_in(&TestContext::new(), &uses), too_many(65_539));

    // Those of earlier compilations count.
    let ctx = TestContext::new();
    assert_eq!(errors_in(&ctx, &variables("A", 40_000)), vec![]);
    assert_eq!(errors_in(&ctx, &variables("B", 25_536)), vec![]);
    assert_eq!(errors_in(&ctx, "A0 = B25535"), vec![]);
    assert_eq!(errors_in(&ctx, "\nvar C"), too_many(2));
    assert_eq!(errors_in(&ctx, "class C {}")[0], too_many(1)[0]);
}

#[test]
fn there_are_at_most_65536_method_names() {
    let definitions = [
        "foo() {}",
        "static foo() {}",
        "foreign foo()",
        "construct new() {}",
        "foo { bar }",
    ];
    for definition in definitions {
        let ctx = TestContext::new();
        ctx.define_module_variable("Object");
        for i in 0..65_536 {
            ctx.intern_method(&format!("m{i}"));
        }
        let errors = errors_in(&ctx, &format!("class A {{\n{definition}\n}}"));
        let expected = (2, "Method limit of 65535 reached.".to_string());
        assert_eq!(errors[0], expected, "{definition}");
    }
}

#[test]
fn functions_close_over_at_most_256_variables() {
    let locals = |prefix| variables(prefix, 200);
    let uses = |prefix, count| repeat(count, |i| format!("{prefix}{i}\n"));
    // The innermost function uses few variables itself, but the one around it has
    // to capture all of them.
    let source = |count| {
        format!(
            "{{\n{}Fn.new {{\n{}Fn.new {{\n{}Fn.new {{\n{}}}\n}}\n}}\n}}\nvar Fn",
            locals("a"),
            locals("b"),
            uses("a", 200),
            uses("b", count)
        )
    };
    assert_eq!(errors_in(&TestContext::new(), &source(56)), vec![]);
    let errors = errors_in(&TestContext::new(), &source(57));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].1, "Too many closure variables in function");
}

/// Compiling something 16 times as long should not take much longer than that.
#[test]
fn compile_time_is_proportional_to_the_length() {
    use std::time::Instant;

    let shapes: [(&str, &dyn Fn(usize) -> String); 8] = [
        ("variables", &|n| {
            repeat(n, |i| format!("var A{i} = 1\nA{i} = A{i} + 1\n"))
        }),
        ("uses before the definition", &|n| {
            repeat(n, |i| format!("A{i}\n")) + &repeat(n, |i| format!("var A{i}\n"))
        }),
        ("methods", &|n| {
            let methods = repeat(n, |i| format!("m{i}() {{ 1 }}\n"));
            format!("var Object\nclass A {{\n{methods}}}\n")
        }),
        ("list", &|n| {
            format!("var List\n[{}]", repeat(n, |i| format!("\"{i}\", ")))
        }),
        ("map", &|n| {
            format!(
                "var Map\nvar a = {{{}}}",
                repeat(n, |i| format!("{i}: 1, "))
            )
        }),
        ("interpolation", &|n| {
            format!("var List\n\"{}\"", repeat(n, |i| format!("%({i})")))
        }),
        ("functions", &|n| {
            format!("var Fn\n{}", repeat(n, |i| format!("Fn.new {{ {i} }}\n")))
        }),
        ("errors", &|n| repeat(n, |_| "break\n".to_string())),
    ];
    for (name, shape) in shapes {
        let time = |count| {
            let source = shape(count);
            let times = (0..3).map(|_| {
                let start = Instant::now();
                drop(Compiler::compile(&TestContext::new(), &source).map_err(|e| e.to_string()));
                start.elapsed()
            });
            times.min().unwrap()
        };
        let (short, long) = (time(1000), time(16_000));
        assert!(long < short * 80, "{name}: {short:?}, {long:?}");
    }
}

#[test]
fn operators_in_a_row_are_not_nesting() {
    const N: usize = 100_000;
    let sources = [
        format!("1{}", " + 1".repeat(N)),
        format!("1{}", ".abs".repeat(N)),
        format!("1{}", ".max(2)".repeat(N)),
        format!("Fn{}", ".new { 1 }".repeat(50_000)),
        format!("Num{}", "[1]".repeat(N)),
        format!("1{}.x = 1", "[1].abs".repeat(N)),
        format!("1{}[1] = 1", ".abs".repeat(N)),
        format!("var a = 1{}", " == 1".repeat(N)),
        // Longer ones jump too far.
        format!("1{}", " && 1".repeat(10_000)),
        format!("1{}", " || 1".repeat(10_000)),
        format!("1{}", " && 1 || 1".repeat(5000)),
        format!("if (1) 1{} else 1", " else if (1) 1".repeat(4000)),
        format!("if (1) 1{}", " else if (1) 1".repeat(4000)),
    ];
    for source in sources {
        let ctx = TestContext::new();
        for name in ["Fn", "Num", "Object"] {
            ctx.define_module_variable(name);
        }
        let errors = errors_in(&ctx, &source);
        assert_eq!(errors, [], "{}", &source[..40]);
    }
}

#[test]
fn logical_operators_in_a_row_skip_all_the_rest() {
    use Instruction::{And, Constant, Or, Pop};
    let start = |source| {
        let (mut code, _) = compile(&TestContext::new(), source);
        code.truncate(code.iter().position(|it| *it == Pop).unwrap());
        code
    };
    let one = Constant(0);
    let and = [one, And(3), one, And(1), one];
    assert_eq!(start("1 && 1 && 1"), and);
    assert_eq!(start("1 && (1 && 1)"), and);
    assert_eq!(start("(1 && 1) && 1"), [one, And(1), one, And(1), one]);
    let mixed = [one, And(1), one, Or(5), one, And(1), one, Or(1), one];
    assert_eq!(start("1 && 1 || 1 && 1 || 1"), mixed);
}

/// Code that nests as deep as the limit has to fit the stack that its documentation
/// promises. If it does not, this crashes.
#[test]
fn the_deepest_code_fits_the_stack() {
    let shapes: [(&str, &str); 24] = [
        ("(", ")"),
        ("-", ""),
        ("[", "]"),
        ("[{1: ", "}]"),
        ("[{(", "): 1}]"),
        ("Fn[", "]"),
        ("Fn.b(1, ", ")"),
        ("1 + (", ")"),
        ("1 || (1 && 1 == 1 + 1 * (", "))"),
        ("1 ? 1 : ", ""),
        ("1 ? (", ") : 1"),
        ("Fn = ", ""),
        ("Fn.a = ", ""),
        ("Fn[1] = ", ""),
        ("Fn.new { ", " }"),
        ("Fn.new {\nreturn ", "\n}"),
        ("Fn.new {\nvar a = ", "\n}"),
        ("Fn.new { if (1) return ", " }"),
        ("{\n", "\n}"),
        ("if (1) ", ""),
        ("if (1) 1 else {\n", "\n}"),
        ("for (a in 1) {\n", "\n}"),
        ("class A {\nf() {\n", "\n}\n}"),
        ("class A {\nf() { super(Fn.new {\n", "\n}) }\n}"),
    ];
    for max_nesting in [500, 2000] {
        for (open, close) in shapes {
            let is_accepted = move |depth: usize| {
                let ctx = TestContext {
                    max_nesting,
                    ..TestContext::new()
                };
                for name in ["Fn", "List", "Map", "Object"] {
                    ctx.define_module_variable(name);
                }
                let nested = format!("{}1{}", open.repeat(depth), close.repeat(depth));
                let errors = errors_in(&ctx, &format!("{{\n{nested}\n}}"));
                if let Some((_, message)) = errors.first() {
                    // For loops take three variables each.
                    let too_deep = ["Code is nested too deeply.", TOO_MANY_LOCALS];
                    assert!(too_deep.contains(&message.as_str()), "{open}: {message}");
                }
                errors.is_empty()
            };
            // Tests can unwind.
            let percent = if cfg!(debug_assertions) { 600 } else { 150 };
            let size = (40_000 + max_nesting * 100) * percent / 100;
            let thread = std::thread::Builder::new().stack_size(size);
            let deepest = thread.spawn(move || {
                let (mut accepted, mut rejected) = (1, max_nesting);
                while rejected - accepted > 1 {
                    let depth = usize::midpoint(accepted, rejected);
                    if is_accepted(depth) {
                        accepted = depth;
                    } else {
                        rejected = depth;
                    }
                }
                accepted
            });
            let deepest = deepest.unwrap().join().unwrap();
            assert!(deepest > max_nesting / 70, "{open}: only {deepest}");
        }
    }
}
