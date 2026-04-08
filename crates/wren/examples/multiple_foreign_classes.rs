// Example: Multiple foreign classes using derive macros

use wren::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign};
use wren::WrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

// --- Counter ---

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

// --- Point ---

#[derive(Default, WrenForeign)]
struct Point {
    #[wren(getter)]
    x: f64,
    #[wren(getter)]
    y: f64,
}

#[wren_methods]
impl Point {
    #[wren]
    fn translate(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
    }

    #[wren]
    fn distance_to(&self, other_x: f64, other_y: f64) -> f64 {
        let dx = self.x - other_x;
        let dy = self.y - other_y;
        (dx * dx + dy * dy).sqrt()
    }
}

// --- Timer ---

#[derive(WrenForeign)]
struct Timer {
    #[wren(getter)]
    label: String,
    #[wren(getter)]
    elapsed: f64,
}

impl Default for Timer {
    fn default() -> Self {
        Timer {
            label: "default".to_string(),
            elapsed: 0.0,
        }
    }
}

#[wren_methods]
impl Timer {
    #[wren]
    fn tick(&mut self, seconds: f64) {
        self.elapsed += seconds;
    }

    #[wren]
    fn reset(&mut self) {
        self.elapsed = 0.0;
    }
}

fn main() {
    println!("=== Multiple Foreign Classes Example ===\n");

    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();

    // Register all three foreign classes.
    Counter::register(&mut class_registry, &mut method_registry);
    Point::register(&mut class_registry, &mut method_registry);
    Timer::register(&mut class_registry, &mut method_registry);

    let mut vm = WrenVm::with_foreign(
        |text| print!("{text}"),
        None,
        None,
        method_registry,
        class_registry,
    );

    // Combine generated Wren declarations.
    let counter_wren = Counter::to_wren();
    let point_wren = Point::to_wren();
    let timer_wren = Timer::to_wren();

    let script = format!(
        r#"
        {counter_wren}
        {point_wren}
        {timer_wren}

        // --- Counter ---
        System.print("=== Counter ===")
        var c = Counter.new()
        c.increment(10)
        c.increment(5)
        System.print("Counter value: %(c.value)")
        c.reset()
        System.print("After reset: %(c.value)")

        // --- Point ---
        System.print("\n=== Point ===")
        var p = Point.new()
        System.print("Origin: (%(p.x), %(p.y))")
        p.translate(3, 4)
        System.print("After translate(3, 4): (%(p.x), %(p.y))")
        System.print("Distance to origin: %(p.distanceTo(0, 0))")

        // --- Timer ---
        System.print("\n=== Timer ===")
        var t = Timer.new()
        System.print("Label: %(t.label)")
        t.tick(1.5)
        t.tick(2.3)
        System.print("Elapsed: %(t.elapsed) seconds")
        t.reset()
        System.print("After reset: %(t.elapsed) seconds")
    "#
    );

    let result = vm.interpret("main", &script);

    match result {
        Ok(()) => println!("\n✓ Multiple foreign classes example completed!"),
        Err(e) => eprintln!("\n✗ Error: {e:?}"),
    }
}
