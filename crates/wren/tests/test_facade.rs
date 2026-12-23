// Tests for the `wren` facade crate re-exports.

use wren::{WrenError, WrenVm};

#[test]
fn test_vm_creation() {
    let _vm = WrenVm::new(|_text| {});
}

#[test]
fn test_interpret_hello() {
    let output = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let output_clone = std::sync::Arc::clone(&output);

    let mut vm = WrenVm::new(move |text| {
        output_clone.lock().unwrap().push_str(text);
    });

    vm.interpret("main", r#"System.print("hello")"#).unwrap();

    assert_eq!(*output.lock().unwrap(), "hello\n");
}

#[test]
fn test_compile_error() {
    let mut vm = WrenVm::new(|_| {});

    let result = vm.interpret("main", "System.print(");

    assert!(result.is_err());
    match result.unwrap_err() {
        WrenError::Compile(error) => {
            assert!(!error.diagnostics.is_empty());
        }
        other => panic!("Expected CompileError, got: {other:?}"),
    }
}

#[test]
fn test_runtime_error() {
    let mut vm = WrenVm::new(|_| {});

    let result = vm.interpret("main", r#"Fiber.abort("boom")"#);

    assert!(result.is_err());
    match result.unwrap_err() {
        WrenError::Runtime(error) => {
            assert_eq!(error.message, "boom");
        }
        other => panic!("Expected RuntimeError, got: {other:?}"),
    }
}

#[test]
fn test_version_constants() {
    let numbers = [
        wren::VERSION_MAJOR,
        wren::VERSION_MINOR,
        wren::VERSION_PATCH,
    ];
    assert_eq!(
        numbers.map(|n| n.to_string()).join("."),
        wren::VERSION_STRING
    );
}

#[test]
fn test_prelude_imports() {
    // Verify the prelude module re-exports key types.
    use wren::prelude::*;

    let _methods = ForeignMethodRegistry::new();
    let _classes = ForeignClassRegistry::new();

    // WrenType should be accessible through prelude.
    let _ = WrenType::Bool;
    let _ = WrenType::Num;
    let _ = WrenType::String;
}

#[test]
fn test_foreign_method_registry() {
    use wren::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenSlotApi};
    use wren::objects::ForeignMethodFn;
    use wren::WrenResult;

    fn dummy_method(_vm: &dyn WrenSlotApi) -> WrenResult<()> {
        Ok(())
    }

    fn dummy_allocator(vm: &dyn WrenSlotApi) -> WrenResult<()> {
        // Must allocate foreign memory for the C VM to recognise the instance.
        unsafe { vm.set_slot_new_foreign(0, 0, 1) };
        Ok(())
    }

    let mut method_registry = ForeignMethodRegistry::new();
    method_registry.register(
        "main",
        "Foo",
        false,
        "bar()",
        ForeignMethodFn::Plain(dummy_method),
    );

    let mut class_registry = ForeignClassRegistry::new();
    class_registry.register("main", "Foo", ForeignMethodFn::Plain(dummy_allocator), None);

    let mut vm = WrenVm::with_foreign(|_| {}, None, None, method_registry, class_registry);

    let result = vm.interpret(
        "main",
        r"
        foreign class Foo {
            construct new() {}
            foreign bar()
        }
        var f = Foo.new()
        f.bar()
    ",
    );

    assert!(result.is_ok(), "Foreign method call failed: {result:?}");
}

#[test]
fn test_multiple_interpret_calls() {
    let mut vm = WrenVm::new(|_| {});

    vm.interpret("main", r"var x = 1").unwrap();
    vm.interpret("main", r"var y = x + 1").unwrap();
    // Variables persist across interpret calls within the same module.
    vm.interpret("main", r"System.print(y)").unwrap();
}
