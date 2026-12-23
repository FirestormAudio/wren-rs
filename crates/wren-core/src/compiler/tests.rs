//! Compiler tests
//!
//! Uses a lightweight `TestContext` that implements `CompilationContext`
//! without requiring any VM.

use core::cell::RefCell;

use super::*;
use crate::compiler::CompilationContext;
use crate::objects::ForeignMethodFn;
use crate::pools::{FunctionPool, StringPool};
use crate::value::Value;

/// Lightweight compilation context for compiler unit tests.
///
/// Provides string/function pool interning and symbol tracking without any VM.
struct TestContext {
    strings: RefCell<StringPool>,
    functions: RefCell<FunctionPool>,
    symbols: RefCell<Vec<String>>,
    variables: RefCell<Vec<String>>,
}

impl TestContext {
    fn new() -> Self {
        Self {
            strings: RefCell::new(StringPool::new()),
            functions: RefCell::new(FunctionPool::new()),
            symbols: RefCell::new(Vec::new()),
            variables: RefCell::new(Vec::new()),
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

    fn string_pool(&self) -> &StringPool {
        unsafe { &*std::ptr::addr_of!(*self.strings.borrow()) }
    }

    fn function_pool(&self) -> &FunctionPool {
        unsafe { &*std::ptr::addr_of!(*self.functions.borrow()) }
    }

    fn store_function(&self, function: ObjFunction) -> Value {
        let id = self.functions.borrow_mut().store(function);
        Value::Function(id)
    }

    fn intern_method(&self, name: &str) -> u32 {
        let mut symbols = self.symbols.borrow_mut();
        if let Some(pos) = symbols.iter().position(|s| s == name) {
            return pos as u32;
        }
        let idx = symbols.len();
        symbols.push(name.to_string());
        idx as u32
    }

    fn find_module_variable(&self, name: &str) -> Option<usize> {
        self.variables.borrow().iter().position(|v| v == name)
    }

    fn module_variable_count(&self) -> usize {
        self.variables.borrow().len()
    }

    fn define_module_variable(&self, name: &str) -> usize {
        let mut vars = self.variables.borrow_mut();
        if let Some(pos) = vars.iter().position(|v| v == name) {
            return pos;
        }
        let idx = vars.len();
        vars.push(name.to_string());
        idx
    }

    fn init_module_variables(&self, count: usize) {
        let mut vars = self.variables.borrow_mut();
        if vars.len() < count {
            vars.resize(count, String::new());
        }
    }

    fn current_module_name(&self) -> Option<String> {
        None
    }

    fn resolve_foreign_method(
        &self,
        _module: &str,
        _class: &str,
        _is_static: bool,
        _signature: &str,
    ) -> Option<ForeignMethodFn> {
        None
    }

    fn register_foreign_method(
        &self,
        _module: &str,
        _class: &str,
        _is_static: bool,
        _signature: &str,
        _function: ForeignMethodFn,
    ) {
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

#[cfg(feature = "debug")]
#[test]
fn emits_class_field_names_when_attached() {
    use crate::vm::debug::{install, uninstall, DebugSession};
    use std::collections::HashSet;

    let (_session, hook) = DebugSession::new(HashSet::new());
    install(hook);

    let ctx = TestContext::new();
    // Pre-register "Object" as a core variable so the class superclass lookup succeeds.
    ctx.define_module_variable("Object");
    let src = "class Point {\n  construct new(x, y) {\n    _x = x\n    _y = y\n  }\n}\n";
    let classes = Compiler::compile(&ctx, src).unwrap().debug_classes;

    uninstall();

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

#[cfg(feature = "debug")]
#[test]
fn emits_debug_locals_for_block_locals_when_attached() {
    use crate::vm::debug::{install, uninstall, DebugSession};
    use std::collections::HashSet;

    let (_session, hook) = DebugSession::new(HashSet::new());
    install(hook);

    let ctx = TestContext::new();
    let src = "{\n  var a = 1\n  var b = 2\n}\n";
    let debug_locals = Compiler::compile(&ctx, src).unwrap().function.debug_locals;

    uninstall();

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
    let errors = |source: &str| -> Vec<(usize, String)> {
        match Compiler::compile(&TestContext::new(), source) {
            Ok(_) => Vec::new(),
            Err(WrenError::Compile { diagnostics, .. }) => diagnostics
                .into_iter()
                .map(|d| (d.span.start_line_col(source).0, d.message))
                .collect(),
            Err(error) => panic!("{error}"),
        }
    };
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
