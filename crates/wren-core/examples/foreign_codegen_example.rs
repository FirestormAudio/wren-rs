//! Macro-based foreign class example using the C backend.
//!
//! This is the C-backend equivalent of `wren/examples/foreign_codegen_example.rs`.
//! The `#[derive(WrenForeign)]` + `#[wren_methods]` code is identical.

use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign};
use wren_core::vm::CWrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

/// Example showing automated codegen for foreign classes.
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

fn main() {
    println!("=== Wren Foreign Codegen Example (C Backend) ===\n");

    // Create registries — identical to the WrenVm version.
    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();
    Counter::register(&mut class_registry, &mut method_registry);

    // Create C-backend VM with foreign registries.
    let mut vm = CWrenVm::with_foreign(
        |text| print!("{text}"),
        None,
        None,
        method_registry,
        class_registry,
    );

    // Generate Wren class declaration automatically.
    let counter_wren = Counter::to_wren();
    println!("Generated Wren code:\n{counter_wren}\n");

    let script = format!(
        r#"
        {counter_wren}

        System.print("=== Testing Counter ===")
        var counter = Counter.new()

        counter.increment(5)
        System.print("After increment(5): %(counter.value)")

        counter.increment(3)
        System.print("After increment(3): %(counter.value)")

        counter.reset()
        System.print("After reset(): %(counter.value)")
    "#
    );

    let result = vm.interpret("main", &script);

    match result {
        Ok(()) => println!("\n✓ Codegen example completed successfully!"),
        Err(e) => eprintln!("\n✗ Error: {e:?}"),
    }
}
