// Example: Foreign classes using derive macros

use wren::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign};
use wren::WrenVm;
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
    println!("=== Wren Foreign Codegen Example ===\n");

    // Create registries using the generated `register` method.
    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();
    Counter::register(&mut class_registry, &mut method_registry);

    // Create VM with foreign registries.
    let mut vm = WrenVm::with_foreign(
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
