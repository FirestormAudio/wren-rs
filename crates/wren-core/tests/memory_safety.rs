//! Regression tests for scripts that used to corrupt memory in the host.
//!
//! The C VM guards its embedding contracts with asserts that are compiled out
//! of release builds, so each of these must be rejected on the Rust side.

use std::sync::{Arc, Mutex};

use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry, FromSlot, WrenSlotApi};
use wren_core::vm::CWrenVm;
use wren_core::ForeignMethodFn;
use wren_macros::{wren, wren_methods, WrenForeign};

#[derive(Default, WrenForeign)]
struct Greeter;

#[wren_methods]
impl Greeter {
    #[wren]
    fn greet(&self, name: String) -> String {
        format!("hi {name}")
    }
}

#[derive(Default, Clone, WrenForeign)]
struct Samples {
    values: Vec<f64>,
}

#[wren_methods]
impl Samples {
    #[wren]
    fn matches(&self, other: Samples) -> f64 {
        (self.values.len() + other.values.len()) as f64
    }
}

const CLASSES: &str = "
foreign class Greeter {
  construct new() {}
  foreign greet(name)
}
foreign class Samples {
  construct new() {}
  foreign matches(other)
}
";

fn run(script: &str) -> (Result<(), String>, String) {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    Greeter::register(&mut classes, &mut methods);
    Samples::register(&mut classes, &mut methods);
    let mut vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        None,
        methods,
        classes,
    );
    let result = vm.interpret("main", script).map_err(|e| e.to_string());
    drop(vm);
    let text = output.lock().unwrap().clone();
    (result, text)
}

fn nested_closures(depth: usize) -> String {
    let mut body = "System.print(\"x\")".to_string();
    for _ in 0..depth {
        body = format!("Fn.new {{\n{body}\n}}.call()");
    }
    body
}

/// The C VM has room for eight temporary roots.
#[test]
fn deeply_nested_closures_do_not_overflow_the_root_stack() {
    for depth in [6, 7, 12, 40] {
        let (result, output) = run(&nested_closures(depth));
        assert_eq!(result, Ok(()), "depth {depth}");
        assert_eq!(output, "x\n", "depth {depth}");
    }
}

#[test]
fn argument_of_the_wrong_type_is_a_wren_error() {
    for arg in ["12", "null", "true", "[]", "Greeter"] {
        let (result, _) = run(&format!("{CLASSES}\nGreeter.new().greet({arg})"));
        let error = result.expect_err(arg);
        assert!(error.contains("expected a string"), "{arg}: {error}");
    }
}

#[test]
fn wrong_type_error_can_be_caught_by_the_script() {
    let (result, output) = run(&format!(
        "{CLASSES}\nvar f = Fiber.new {{ Greeter.new().greet(1) }}\nf.try()\nSystem.print(f.error != null)"
    ));
    assert_eq!(result, Ok(()));
    assert_eq!(output, "true\n");
}

#[test]
fn foreign_argument_of_another_class_is_a_wren_error() {
    for arg in ["Greeter.new()", "1", "Samples"] {
        let (result, _) = run(&format!("{CLASSES}\nSamples.new().matches({arg})"));
        let error = result.expect_err(arg);
        assert!(error.contains("Samples"), "{arg}: {error}");
    }
    let (result, output) = run(&format!(
        "{CLASSES}\nSystem.print(Samples.new().matches(Samples.new()))"
    ));
    assert_eq!((result, output.as_str()), (Ok(()), "0\n"));
}

/// Methods are bound by name, so a script can bind one to a non-foreign class.
#[test]
fn foreign_method_on_a_non_foreign_receiver_is_a_wren_error() {
    let (result, _) = run("
class Samples {
  construct new() { _a = 1 }
  foreign matches(other)
}
Samples.new().matches(Samples.new())");
    assert!(result.unwrap_err().contains("Samples"));
}

#[test]
fn strings_keep_interior_nul_bytes() {
    let (result, output) = run(&format!(
        "{CLASSES}\nSystem.print(Greeter.new().greet(\"a\\0b\").count)"
    ));
    assert_eq!((result, output.as_str()), (Ok(()), "6\n"));
}

#[test]
fn string_that_is_not_utf8_is_a_wren_error() {
    let (result, _) = run(&format!("{CLASSES}\nGreeter.new().greet(\"\\xff\")"));
    assert!(result.unwrap_err().contains("UTF-8"));
}

#[test]
fn module_name_with_a_nul_byte_is_an_error() {
    let mut vm = CWrenVm::new(|_| {});
    assert!(vm.interpret("a\0b", "1").is_err());
}

#[test]
fn out_of_range_slots_are_errors() {
    fn probe(vm: &dyn WrenSlotApi) -> wren_core::WrenResult<()> {
        assert!(f64::from_slot(vm, 1000).is_err());
        assert!(String::from_slot(vm, 1000).is_err());
        assert!(vm.get_list_count(0).is_err());
        assert!(vm.get_variable("no such module", "X", 0).is_err());
        assert!(vm.get_variable("main", "NoSuchVariable", 0).is_err());
        vm.set_slot_double(500, 1.0);
        assert_eq!(vm.get_slot_double(500).unwrap(), 1.0);
        vm.set_slot_null(0);
        Ok(())
    }
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "P", true, "probe()", ForeignMethodFn::Plain(probe));
    let mut vm = CWrenVm::with_foreign(|_| {}, None, None, methods, ForeignClassRegistry::new());
    vm.interpret("main", "class P {\n foreign static probe()\n}\nP.probe()")
        .unwrap();
}

/// `wrenCall` corrupts the running fiber when used from a foreign method.
#[test]
fn reentrant_call_is_an_error() {
    fn reenter(vm: &dyn WrenSlotApi) -> wren_core::WrenResult<()> {
        let handle = vm.make_call_handle("toString");
        // SAFETY: the handle was just created by this VM and is released once.
        unsafe {
            let result = vm.call(handle);
            vm.release_handle(handle);
            result
        }
    }
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "P", true, "go()", ForeignMethodFn::Plain(reenter));
    let mut vm = CWrenVm::with_foreign(|_| {}, None, None, methods, ForeignClassRegistry::new());
    let error = vm
        .interpret("main", "class P {\n foreign static go()\n}\nP.go()")
        .unwrap_err();
    assert!(error.to_string().contains("foreign method"), "{error}");
}

/// Tests run on 2 MB stacks, so this also checks that the deepest code the
/// parser accepts does not overflow the compiler.
#[test]
fn deeply_nested_source_is_a_compile_error_rather_than_a_crash() {
    let shapes: [fn(usize) -> String; 5] = [
        |n| format!("var a = {}1{}", "(".repeat(n), ")".repeat(n)),
        |n| format!("var a = 1{}", "+1".repeat(n)),
        |n| format!("var a = {}1{}", "1.max(".repeat(n), ")".repeat(n)),
        |n| format!("var a = {}1{}", "Fn.new {".repeat(n), "}".repeat(n)),
        |n| format!("{}1\n{}", "{\n".repeat(n), "}\n".repeat(n)),
    ];
    for shape in shapes {
        let (mut accepted, mut rejected) = (1, 100_000);
        while rejected - accepted > 1 {
            let depth = usize::midpoint(accepted, rejected);
            match run(&shape(depth)).0 {
                Ok(()) => accepted = depth,
                Err(error) => {
                    assert!(error.contains("nested too deeply"), "{error}");
                    rejected = depth;
                }
            }
        }
        assert!(accepted > 100, "only {accepted} levels: {}", shape(3));
    }
}

/// The VM reserves stack for a call based on what the compiler says it needs.
#[test]
fn imports_and_breaks_do_not_shrink_the_stack() {
    const N: usize = 200;
    let deep_list = format!("{}0{}", "[1, ".repeat(150), "]".repeat(150));

    let module = (0..N)
        .map(|i| format!("var V{i} = {i}\n"))
        .collect::<Vec<_>>()
        .concat();
    let imports = (0..N)
        .map(|i| format!("import \"m\" for V{i}\n"))
        .collect::<Vec<_>>()
        .concat();
    let mut vm = CWrenVm::with_modules(
        |_| {},
        |_, name| Some(name.to_string()),
        move |_| Some(module.clone()),
    );
    vm.interpret("main", &format!("{imports}var list = {deep_list}"))
        .unwrap();

    let locals = (0..N)
        .map(|i| format!("var v{i} = {i}\n"))
        .collect::<Vec<_>>()
        .concat();
    let (result, output) = run(&format!(
        "Fn.new {{
while (true) {{
{locals}if (v1 == 2) break
if (v1 == 3) break
var list = {deep_list}
System.print(list.count)
break
}}
}}.call()"
    ));
    assert_eq!((result, output.as_str()), (Ok(()), "2\n"));
}
