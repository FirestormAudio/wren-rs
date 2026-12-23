//! Regression tests for scripts that used to corrupt memory in the host.
//!
//! The C VM guards its embedding contracts with asserts that are compiled out
//! of release builds, so each of these must be rejected on the Rust side.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use wren_core::foreign::{
    ForeignClassRegistry, ForeignMethodRegistry, FromSlot, Handle, ToSlot, WrenForeign, WrenSlotApi,
};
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
        assert!(
            error.starts_with("Argument 1 must be a string."),
            "{arg}: {error}"
        );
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

/// Another reference to the VM could change the arguments of the running method.
#[test]
fn a_foreign_method_can_not_use_the_vm_it_is_called_by() {
    thread_local!(static VM: RefCell<Option<Rc<CWrenVm>>> = const { RefCell::new(None) });
    fn probe(_: &dyn WrenSlotApi) -> wren_core::WrenResult<()> {
        VM.with_borrow(|vm| vm.as_ref().unwrap().set_slot_null(0));
        Ok(())
    }
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "P", true, "go()", ForeignMethodFn::Plain(probe));
    let mut vm = CWrenVm::with_foreign(|_| {}, None, None, methods, ForeignClassRegistry::new());
    vm.interpret("main", "class P {\n foreign static go()\n}")
        .unwrap();
    let vm = Rc::new(vm);
    VM.set(Some(vm.clone()));
    let method = vm.make_call_handle("go()");
    vm.get_variable("main", "P", 0).unwrap();
    // SAFETY: the handle was just created and is released once.
    unsafe {
        let error = vm.call(method).unwrap_err().to_string();
        assert!(error.starts_with("foreign method panicked"), "{error}");
        vm.release_handle(method);
    }
    vm.set_slot_null(0);
    VM.set(None);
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

type Method = fn(&dyn WrenSlotApi) -> wren_core::WrenResult<()>;

/// Runs `script` after declaring `H.f(_)` as the given foreign method.
fn run_with(f: Method, script: &str) -> (Result<(), String>, String) {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "H", true, "f(_)", ForeignMethodFn::Plain(f));
    let mut vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        None,
        methods,
        ForeignClassRegistry::new(),
    );
    let source = format!("class H {{\n foreign static f(x)\n}}\n{script}");
    let result = vm.interpret("main", &source).map_err(|e| e.to_string());
    drop(vm);
    let text = output.lock().unwrap().clone();
    (result, text)
}

/// The interpreter keeps a pointer to the stack, which moves when it grows.
#[test]
fn a_foreign_method_can_grow_the_stack() {
    let grow: Method = |vm| {
        vm.ensure_slots(100_000);
        vm.set_slot_double(0, 1.0);
        Ok(())
    };
    let (result, output) = run_with(
        grow,
        "Fn.new {
  var a = \"local\" + \"x\"
  var r = H.f(1)
  var garbage = List.filled(1000, 0).map {|x| x.toString + a }.toList
  System.print(a)
  System.print(r)
}.call()",
    );
    assert_eq!((result, output.as_str()), (Ok(()), "localx\n1\n"));
}

/// An allocator runs in the middle of a constructor, which still needs its
/// arguments afterwards.
#[test]
fn an_allocator_can_use_more_slots() {
    struct Grows;
    impl WrenForeign for Grows {
        fn allocate(vm: &dyn WrenSlotApi) -> wren_core::WrenResult<Self> {
            vm.set_slot_double(100_000, 1.0);
            Ok(Self)
        }
        fn class_name() -> &'static str {
            "A"
        }
    }

    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut classes = ForeignClassRegistry::new();
    classes.register_type::<Grows>("main", "A");
    let mut vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        None,
        ForeignMethodRegistry::new(),
        classes,
    );
    vm.interpret(
        "main",
        "foreign class A {
  construct new(x) { System.print(x) }
}
Fn.new {
  var local = \"a\" + \"b\"
  var a = A.new(\"x\" + \"y\")
  System.print([local, a.type])
}.call()",
    )
    .unwrap();
    assert_eq!(*output.lock().unwrap(), "xy\n[ab, A]\n");
}

#[test]
fn new_slots_hold_null() {
    let probe: Method = |vm| {
        vm.set_slot_double(300, 1.0);
        for slot in 2..300 {
            assert_eq!(vm.get_slot_type(slot), wren_core::foreign::WrenType::Null);
        }
        vm.set_slot_null(0);
        Ok(())
    };
    // The recursion leaves old values on the part of the stack that is unused.
    let (result, _) = run_with(
        probe,
        "class R {
  static down(n) { n == 0 ? \"\" : \"%(n)\" + down(n - 1) }
}
R.down(100)
System.gc()
H.f(1)
System.gc()",
    );
    assert_eq!(result, Ok(()));
}

#[test]
fn calls_need_all_arguments() {
    let mut vm = CWrenVm::new(|_| {});
    vm.interpret(
        "main",
        "class A {\n static m(a, b, c, d) { d }\n}\nvar F = Fn.new { 1 }",
    )
    .unwrap();
    let handle = vm.make_call_handle("m(_,_,_,_)");
    vm.ensure_slots(1);
    vm.get_variable("main", "A", 0).unwrap();
    // SAFETY: the handles are from this VM and are released once, at the end.
    unsafe {
        let error = vm.call(handle).unwrap_err().to_string();
        assert!(error.contains("needs 5 slots, but 1 are set"), "{error}");
        for slot in 1..=4 {
            vm.set_slot_double(slot, slot as f64);
        }
        vm.call(handle).unwrap();
        assert_eq!(vm.get_slot_double(0).unwrap(), 4.0);
        vm.release_handle(handle);

        // A function is a value to call `call()` on, not a call handle.
        vm.get_variable("main", "F", 0).unwrap();
        let function = vm.get_slot_handle(0);
        let error = vm.call(function).unwrap_err().to_string();
        assert!(error.contains("not a call handle"), "{error}");
        vm.release_handle(function);
    }
}

/// There are only instructions for calls with up to 16 arguments.
#[test]
fn call_handles_have_at_most_16_parameters() {
    let vm = CWrenVm::new(|_| {});
    let signature = |count: usize| format!("a_b({})", vec!["_"; count].join(","));
    for signature in [
        signature(17),
        signature(300),
        format!("[{}]", vec!["_"; 17].join(",")),
        format!("[{}]=(_)", vec!["_"; 16].join(",")),
    ] {
        assert!(vm.make_call_handle(&signature).is_null(), "{signature}");
    }
    let handle = vm.make_call_handle(&signature(16));
    assert!(!handle.is_null());
    // SAFETY: the handle was just created.
    unsafe { vm.release_handle(handle) };
}

#[test]
fn unknown_foreign_class_is_a_wren_error() {
    let (result, _) = run("foreign class A {\n construct new() {}\n}\nA.new()");
    let error = result.unwrap_err();
    assert_eq!(
        error,
        "Could not find foreign class 'A'.\n[main line 2] in new()\n[main line 4] in (script)"
    );
}

/// The methods of the built-in modules are C functions that do not check what
/// they are called on.
#[test]
fn other_modules_cannot_use_the_functions_of_built_in_ones() {
    let fake = "class Random {\n construct new() {}\n foreign float()\n}";
    let script = "import \"random\" for Random\nRandom.new().float()";

    let mut vm = CWrenVm::with_modules(
        |_| {},
        |_, name| Some(name.to_string()),
        move |name| (name == "random").then(|| fake.to_string()),
    );
    assert!(vm.interpret("main", script).is_err());

    let mut vm = CWrenVm::new(|_| {});
    assert!(vm.interpret("random", fake).is_err());

    // Also if the real one was loaded before.
    let mut vm = CWrenVm::new(|_| {});
    vm.interpret("main", script).unwrap();
    let local = format!("{{\n{fake}\nRandom.new().float()\n}}");
    assert!(vm.interpret("random", &local).is_err());
}

/// Scripts can call the private methods of the built-in modules.
#[test]
fn built_in_methods_check_their_arguments() {
    for call in [
        "Meta.compile_(1, true, true)",
        "Meta.compile_(\"1\", 2, true)",
        "Meta.compile_(\"1\", true, true)",
        "Meta.getModuleVariables_([])",
        "Random.new().seed_(\"x\")",
    ] {
        let script = format!("import \"meta\" for Meta\nimport \"random\" for Random\n{call}");
        assert!(run(&script).0.is_err(), "{call}");
    }
    let (result, output) = run("import \"meta\" for Meta
var f = Fn.new { Meta.compile_(\"1 + 2\", true, true) }
System.print(f.call().call())
System.print(Meta.getModuleVariables(\"meta\").contains(\"Meta\"))");
    assert_eq!((result, output.as_str()), (Ok(()), "3\ntrue\n"));
}

#[test]
fn files_do_not_replace_built_in_modules() {
    let dir = std::env::temp_dir().join(format!("wren-built-in-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("random.wren"), "var Random = 1").unwrap();
    // The names of built-in modules are relative to the current directory.
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let mut vm = CWrenVm::with_files(|_| {}, "./app/main");
    let result = vm.interpret(
        "./app/main",
        "import \"random\" for Random\nRandom.new().float()",
    );
    std::env::set_current_dir(previous).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}

fn variable(vm: &mut CWrenVm, name: &str) -> Handle {
    vm.variable("main", name).unwrap().to().unwrap()
}

/// The VM keeps the functions that create and clean up foreign objects among the
/// methods, under names that a script can't use.
#[test]
fn internal_methods_can_not_be_called() {
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    Greeter::register(&mut classes, &mut methods);
    let mut vm = CWrenVm::with_foreign(|_| {}, None, None, methods, classes);
    vm.interpret("main", &Greeter::to_wren()).unwrap();
    let script = "import \"random\" for Random
var greeter = Greeter.new()
var random = Random.new(1)";
    vm.interpret("main", script).unwrap();
    for name in ["greeter", "random"] {
        let object = variable(&mut vm, name);
        for signature in ["<finalize>", "<allocate>", "init new()"] {
            let error = object.invoke(&mut vm, signature, ()).unwrap_err();
            let expected = format!("{signature:?} is not the signature of a method");
            assert!(error.to_string().contains(&expected), "{error}");
        }
    }
    vm.interpret("main", "System.gc()\nrandom.float()").unwrap();
}

#[test]
fn call_handles_need_the_signature_of_a_method() {
    let vm = CWrenVm::new(|_| {});
    for signature in [
        "",
        "a b",
        " a",
        "a_)",
        "a(_",
        "a(",
        "a(_)b",
        "a(_,)",
        "a(x)",
        "(_)",
        "[]",
        "[_",
        "[_](_)",
        "[_]=",
        "a=",
        "=(_)",
        "1a",
        "a.b",
        "a\0",
        "<allocate>(_)",
        "é",
    ] {
        assert!(vm.make_call_handle(signature).is_null(), "{signature:?}");
    }
    for signature in [
        "a",
        "_a1(_)",
        "a()",
        "a_b(_,_)",
        "a=(_)",
        "[_]",
        "[_,_]=(_)",
        "-",
        "!",
        "~",
        "+(_)",
        "==(_)",
        "<=(_)",
        "<(_)",
        "...(_)",
        "is(_)",
    ] {
        let handle = vm.make_call_handle(signature);
        assert!(!handle.is_null(), "{signature:?}");
        // SAFETY: the handle was just created.
        unsafe { vm.release_handle(handle) };
    }
}

/// Instructions refer to methods with 16 bits.
#[test]
fn there_are_at_most_65536_methods() {
    let mut vm = CWrenVm::new(|_| {});
    let script = "class A {\n construct new() {}\n last { 1 }\n}\nvar a = A.new()";
    vm.interpret("main", script).unwrap();
    let object = variable(&mut vm, "a");
    let mut call = |name: &str| {
        let result = object.invoke(&mut vm, name, ());
        result.map(|_| ()).unwrap_err().to_string()
    };
    let limit = (0..=65536).find(|index| {
        let name = format!("m{index}");
        let error = call(&name);
        assert!(
            error.contains(&name) || error.contains("too many"),
            "{error}"
        );
        error.contains("too many")
    });
    assert!(limit.is_some());
    assert!(call("m0").contains("does not implement 'm0'"));
    assert!(vm.make_call_handle("another").is_null());
    object.invoke(&mut vm, "last", ()).unwrap();
    assert!(vm.interpret("main", "a.another").is_err());
    vm.interpret("main", "a.last").unwrap();
}

/// The C VM represents all other values by the bits of a NaN.
#[test]
fn strings_do_not_become_nans_that_look_like_other_values() {
    let mut script = String::from("var numbers = []\n");
    for sign in ["", "-"] {
        for bits in [
            "0x4000000000001",
            "0x4000000000004",
            "0x4000000001234",
            "",
            "1",
        ] {
            let line = format!("numbers.add(Num.fromString(\"{sign}nan({bits})\"))\n");
            script.push_str(&line);
        }
    }
    script.push_str(
        "for (number in numbers) {
  if (number != null) System.write([number.type, number, -number, number + 1])
}
System.gc()",
    );
    let (result, output) = run(&script);
    result.unwrap();
    assert_eq!(output.replace("[Num, nan, nan, nan]", ""), "");
    // Not all C libraries accept the bits.
    assert!(!output.is_empty() || !cfg!(target_env = "gnu"));
}

thread_local! {
    static SHARED_VM: RefCell<Option<Rc<CWrenVm>>> = const { RefCell::new(None) };
    static DROPPED: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default, WrenForeign)]
struct UsesVm;

#[wren_methods]
impl UsesVm {}

impl Drop for UsesVm {
    fn drop(&mut self) {
        let Some(vm) = SHARED_VM.with_borrow(Clone::clone) else {
            return;
        };
        DROPPED.set(DROPPED.get() + 1);
        for slot in 3..200 {
            vm.set_slot_string(slot, &"finalizer".repeat(10));
        }
    }
}

/// A garbage collection can start whenever the VM needs memory.
#[test]
fn a_finalizer_can_not_use_the_vm() {
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    UsesVm::register(&mut classes, &mut methods);
    let mut vm = CWrenVm::with_foreign(|_| {}, None, None, methods, classes);
    vm.interpret("main", &UsesVm::to_wren()).unwrap();
    vm.interpret("main", "for (i in 1..200) UsesVm.new()")
        .unwrap();
    let vm = Rc::new(vm);
    SHARED_VM.set(Some(vm.clone()));
    let text = "garbage ".repeat(1000);
    // This is more than the VM allocates before it collects garbage.
    for _ in 0..3000 {
        vm.set_slot_string(0, &text);
    }
    assert!(DROPPED.get() > 0);
    assert_eq!(vm.get_slot_string(0).unwrap(), text);
    assert_eq!(vm.get_slot_count(), 1);
    SHARED_VM.set(None);
}

/// The garbage collector keeps the values in all slots.
#[test]
fn creating_values_frees_the_slots_that_it_needs() {
    let mut vm = CWrenVm::new(|_| {});
    let nested = || vec![vec!["a"]];
    vm.set_slot_string(2, "text");
    for _ in 0..3 {
        vm.create(nested()).unwrap();
        nested().to_slot(&vm, 1).unwrap();
        assert!(vm.create([Err("no"), Ok(1)]).is_err());
        assert_eq!(vm.get_slot_count(), 3);
    }
    assert_eq!(vm.get_slot_string(2).unwrap(), "text");
    assert_eq!(Vec::<Vec<String>>::from_slot(&vm, 1).unwrap(), nested());
}

/// The core library has methods for its own use, but scripts can call them.
#[test]
fn private_methods_check_their_arguments() {
    for value in ["1", "null", "[]"] {
        let (result, output) = run(&format!("System.writeString_({value})"));
        assert!(result
            .unwrap_err()
            .starts_with("Argument must be a string."));
        assert_eq!(output, "");
    }
}

#[test]
fn a_fiber_that_did_not_start_can_fail() {
    let (result, _) = run("var fiber = Fiber.new {\n  1\n}\nfiber.transferError(\"no\")");
    assert_eq!(result.unwrap_err(), "no\n[main line 2] in <block>");
}

#[test]
fn strings_can_be_searched_for_all_bytes() {
    let script = "var text = \"a\\xff\\xfeb\"
System.write([text.indexOf(\"\\xff\\xfe\"), text.indexOf(\"b\\xff\"), text.split(\"\\xff\").count])";
    let (result, output) = run(script);
    assert_eq!((result, output.as_str()), (Ok(()), "[1, -1, 2]"));
}

#[test]
#[ignore = "needs 7 GB of memory"]
fn strings_can_be_longer_than_2_gb() {
    let vm = CWrenVm::new(|_| {});
    let length = (1 << 31) + 1;
    vm.set_slot_bytes(0, &vec![b'a'; length]);
    assert_eq!(vm.get_slot_bytes(0).unwrap().len(), length);
    assert_eq!(String::from_slot(&vm, 0).unwrap().len(), length);
}
