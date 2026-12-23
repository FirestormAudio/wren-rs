//! What the host learns when a script fails.

use wren_core::vm::CWrenVm;
use wren_core::{WrenError, WrenSlotApi};

fn vm() -> CWrenVm {
    CWrenVm::with_modules(
        |_| {},
        |_, name| Some(name.to_string()),
        |name| match name {
            "good" => {
                Some("var X = 1\nclass F {\nstatic fail() { Fiber.abort(\"inner\") }\n}".into())
            }
            "bad" => Some("var ok = 1\n\nvar = 2\n".into()),
            "nested" => Some("import \"bad\"".into()),
            _ => None,
        },
    )
}

#[test]
fn compile_error_says_where_it_is() {
    let error = vm()
        .interpret("main", "var a = 1\nvar b = c\n")
        .unwrap_err();
    let text = error.to_string();
    let WrenError::Compile(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.module, "main");
    assert_eq!(error.source, "var a = 1\nvar b = c\n");
    assert_eq!(error.line(&error.diagnostics[0]), 2);
    assert!(text.starts_with("[main line 2] Error: "), "{text}");
}

#[test]
fn runtime_error_has_a_stack_trace() {
    let source =
        "import \"good\" for F\nclass A {\n  static run() {\n    F.fail()\n  }\n}\nA.run()";
    let error = vm().interpret("main", source).unwrap_err();
    let WrenError::Runtime(error) = &error else {
        panic!("{error:?}")
    };
    assert_eq!(error.message, "inner");
    let trace: Vec<_> = error
        .trace
        .iter()
        .map(|f| (f.module.as_str(), f.line, f.function.as_str()))
        .collect();
    assert_eq!(
        trace,
        [
            ("good", 3, "fail()"),
            ("main", 4, "run()"),
            ("main", 7, "(script)")
        ]
    );
}

#[test]
fn compile_error_in_an_import_reaches_the_host() {
    for source in ["import \"bad\"", "import \"nested\""] {
        let error = vm().interpret("main", source).unwrap_err();
        let text = error.to_string();
        let WrenError::Runtime(error) = error else {
            panic!("{error:?}")
        };
        assert_eq!(error.message, "Could not compile module 'bad'.");
        let [compile_error] = &error.compile_errors[..] else {
            panic!("{error:?}")
        };
        assert_eq!(compile_error.module, "bad");
        assert_eq!(compile_error.line(&compile_error.diagnostics[0]), 3);
        assert!(text.contains("[bad line 3] Error: "), "{text}");
    }
}

#[test]
fn errors_do_not_leak_into_later_calls() {
    let mut vm = vm();
    vm.interpret("main", "import \"bad\"").unwrap_err();
    vm.interpret("main", "Fiber.new { Fiber.abort(\"caught\") }.try()")
        .unwrap();
    let error = vm.interpret("main", "Fiber.abort(\"second\")").unwrap_err();
    let WrenError::Runtime(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.message, "second");
    assert_eq!(error.trace.len(), 1);
    assert!(error.compile_errors.is_empty());
}

#[test]
fn calls_from_the_host_report_the_same_errors() {
    let mut vm = vm();
    vm.interpret("main", "class A {\nstatic run() { null.foo }\n}")
        .unwrap();
    vm.ensure_slots(1);
    let error = {
        vm.get_variable("main", "A", 0).unwrap();
        let method = vm.make_call_handle("run()");
        // SAFETY: the handle belongs to this VM and is released once.
        let result = unsafe { vm.call(method) };
        unsafe { vm.release_handle(method) };
        result.unwrap_err()
    };
    let WrenError::Runtime(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.message, "Null does not implement 'foo'.");
    assert_eq!(error.trace[0].line, 2);
}

#[test]
fn nul_bytes_in_names_are_errors() {
    let mut vm = vm();
    assert!(matches!(
        vm.interpret("a\0b", "1"),
        Err(WrenError::InvalidModuleName(name)) if name == "a\0b"
    ));
    assert!(vm.get_variable("a\0b", "X", 0).is_err());
    assert!(vm.get_variable("main", "X\0", 0).is_err());
    assert!(vm.make_call_handle("a\0()").is_null());
}
