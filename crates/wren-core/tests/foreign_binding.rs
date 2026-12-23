//! How foreign classes and methods are looked up and bound.

use std::ffi::c_void;
use std::fmt::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use wren_core::vm::CWrenVm;
use wren_core::{ForeignClassRegistry, ForeignMethodFn, ForeignMethodRegistry, WrenSlotApi};

fn returns(value: f64) -> ForeignMethodFn {
    ForeignMethodFn::Closure(Rc::new(move |vm: &dyn WrenSlotApi| {
        vm.set_slot_double(0, value);
        Ok(())
    }))
}

fn run(classes: ForeignClassRegistry, methods: ForeignMethodRegistry, source: &str) -> String {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        Some(Box::new(|name| {
            (name == "other").then(|| "class A {\nforeign static id\n}".to_string())
        })),
        methods,
        classes,
    );
    vm.interpret("main", source).unwrap();
    drop(vm);
    let output = output.lock().unwrap();
    output.clone()
}

#[test]
fn a_vm_can_have_any_number_of_foreign_methods() {
    const COUNT: usize = 1000;
    let mut methods = ForeignMethodRegistry::new();
    let mut source = String::new();
    // A class can only have so many methods in one function's constants.
    for class in 0..10 {
        writeln!(source, "class A{class} {{").unwrap();
        for method in 0..COUNT / 10 {
            let id = class * 100 + method;
            methods.register(
                "main",
                format!("A{class}"),
                true,
                format!("m{id}"),
                returns(id as f64),
            );
            writeln!(source, "foreign static m{id}").unwrap();
        }
        writeln!(source, "}}").unwrap();
    }
    source.push_str("var sum = 0\n");
    for id in 0..COUNT {
        writeln!(source, "sum = sum + A{}.m{id}", id / 100).unwrap();
    }
    source.push_str("System.print(sum)");
    assert_eq!(
        run(ForeignClassRegistry::new(), methods, &source),
        "499500\n"
    );
}

#[test]
fn a_vm_can_have_any_number_of_raw_finalizers() {
    static FINALIZED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn finalize(_: *mut c_void) {
        FINALIZED.fetch_add(1, Ordering::Relaxed);
    }
    fn allocate(vm: &dyn WrenSlotApi) -> wren_core::WrenResult<()> {
        // SAFETY: slot 0 holds the foreign class being instantiated.
        unsafe { vm.set_slot_new_foreign(0, 0, 8) };
        Ok(())
    }

    let mut classes = ForeignClassRegistry::new();
    let mut source = String::new();
    for class in 0..200 {
        classes.register(
            "main",
            format!("A{class}"),
            ForeignMethodFn::Plain(allocate),
            Some(finalize),
        );
        writeln!(
            source,
            "foreign class A{class} {{\nconstruct new() {{}}\n}}\nA{class}.new()"
        )
        .unwrap();
    }
    run(classes, ForeignMethodRegistry::new(), &source);
    assert_eq!(FINALIZED.load(Ordering::Relaxed), 200);
}

#[test]
fn a_foreign_class_can_be_declared_repeatedly() {
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "A", true, "id", returns(7.0));
    let source =
        "var sum = 0\nfor (i in 1..1000) {\nclass A {\nforeign static id\n}\nsum = sum + A.id\n}\nSystem.print(sum)";
    assert_eq!(run(ForeignClassRegistry::new(), methods, source), "7000\n");
}

#[test]
fn classes_in_different_modules_are_different() {
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "A", true, "id", returns(1.0));
    methods.register("other", "A", true, "id", returns(2.0));
    let source =
        "import \"other\" for A as B\nclass A {\nforeign static id\n}\nSystem.print([A.id, B.id])";
    assert_eq!(
        run(ForeignClassRegistry::new(), methods, source),
        "[1, 2]\n"
    );
}
