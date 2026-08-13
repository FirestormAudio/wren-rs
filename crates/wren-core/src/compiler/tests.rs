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

    fn store_function(&self, function: crate::objects::ObjFunction) -> Value {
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

#[test]
fn test_compiler_number_literal() {
    let ctx = TestContext::new();
    let result = Compiler::compile(&ctx, "42\n").unwrap();
    let (bytecode, constants, _source_spans, _, _) = result;

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_boolean_literals() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "true\n").unwrap();
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());

    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "false\n").unwrap();
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());

    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "null\n").unwrap();
    assert_eq!(constants.len(), 0);
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_grouping() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "(42)\n").unwrap();

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_var_declaration() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "var x = 42\n").unwrap();

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_var_reference() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "var x = 10\nx\n").unwrap();

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(10.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_return_statement() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "return 42\n").unwrap();

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(42.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_expression_statement() {
    let ctx = TestContext::new();
    let (bytecode, _, _, _, _) = Compiler::compile(&ctx, "42\n").unwrap();

    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_block() {
    let ctx = TestContext::new();
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, "{\nvar x = 5\n}\n").unwrap();

    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0], Value::number(5.0));
    assert!(!bytecode.is_empty());
}

#[test]
fn test_compiler_scope() {
    let ctx = TestContext::new();
    let code = "{\nvar x = 1\n{\nvar y = 2\n}\n}\n";
    let (bytecode, constants, _, _, _) = Compiler::compile(&ctx, code).unwrap();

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
    let (_i, _c, _s, _locals, classes) = Compiler::compile(&ctx, src).unwrap();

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
    let (_instrs, _consts, _spans, debug_locals, _) = Compiler::compile(&ctx, src).unwrap();

    uninstall();

    let names: Vec<&str> = debug_locals.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"a"), "expected local `a`, got {names:?}");
    assert!(names.contains(&"b"), "expected local `b`, got {names:?}");
    for d in &debug_locals {
        assert!(d.start <= d.end, "range inverted for {}", d.name);
    }
}
