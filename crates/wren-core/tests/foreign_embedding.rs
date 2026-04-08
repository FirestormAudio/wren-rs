//! Tests for foreign class embedding on the C backend.
//!
//! Demonstrates that `#[derive(WrenForeign)]` + `#[wren_methods]` macros
//! work identically on `CWrenVm` as they do on `WrenVm`.

use std::sync::{Arc, Mutex};
use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign};
use wren_core::vm::CWrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

// ── Foreign class definition ───────────────────────────────────────────

#[derive(Default, WrenForeign)]
struct Counter {
    #[wren(getter)]
    value: f64,
}

#[wren_methods]
impl Counter {
    #[wren]
    fn increment(&mut self, amount: f64) {
        self.value += amount;
    }

    #[wren]
    fn reset(&mut self) {
        self.value = 0.0;
    }
}

// ── Test helpers ───────────────────────────────────────────────────────

fn make_foreign_vm() -> (CWrenVm, Arc<Mutex<String>>) {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();

    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();
    Counter::register(&mut class_registry, &mut method_registry);

    let vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        None,
        method_registry,
        class_registry,
    );
    (vm, output)
}

// ── Tests ──────────────────────────────────────────────────────────────

#[test]
fn foreign_counter_basic() {
    let (mut vm, output) = make_foreign_vm();

    let script = format!(
        r"
        {}
        var c = Counter.new()
        c.increment(5)
        System.print(c.value)
        ",
        Counter::to_wren(),
    );

    vm.interpret("main", &script)
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "5\n");
}

#[test]
fn foreign_counter_reset() {
    let (mut vm, output) = make_foreign_vm();

    let script = format!(
        r"
        {}
        var c = Counter.new()
        c.increment(10)
        c.reset()
        System.print(c.value)
        ",
        Counter::to_wren(),
    );

    vm.interpret("main", &script)
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "0\n");
}

#[test]
fn foreign_counter_multiple_ops() {
    let (mut vm, output) = make_foreign_vm();

    let script = format!(
        r"
        {}
        var c = Counter.new()
        c.increment(3)
        c.increment(7)
        System.print(c.value)
        c.reset()
        c.increment(42)
        System.print(c.value)
        ",
        Counter::to_wren(),
    );

    vm.interpret("main", &script)
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "10\n42\n");
}
