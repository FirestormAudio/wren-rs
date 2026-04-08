// Example: Cooperative Task Scheduler
//
// Demonstrates:
//   - A foreign Clock class wrapping std::time::Instant
//   - Fiber-based cooperative multitasking driven from Wren
//   - #[derive(WrenForeign)] + #[wren_methods] for a simple foreign type

use std::time::Instant;

use wren::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenForeign};
use wren::WrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

/// Foreign clock — wraps `std::time::Instant` and exposes elapsed seconds.
#[derive(WrenForeign)]
struct Clock {
    start: Instant,
}

impl Default for Clock {
    fn default() -> Self {
        Clock {
            start: Instant::now(),
        }
    }
}

#[wren_methods]
impl Clock {
    /// Seconds elapsed since the Clock was created.
    #[wren(getter)]
    fn elapsed(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    /// Reset the clock back to zero.
    #[wren]
    fn reset(&mut self) {
        self.start = Instant::now();
    }
}

fn main() {
    println!("=== Cooperative Task Scheduler ===\n");

    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();
    Clock::register(&mut class_registry, &mut method_registry);

    let mut vm = WrenVm::with_foreign(
        |text| print!("{text}"),
        None,
        None,
        method_registry,
        class_registry,
    );

    let clock_wren = Clock::to_wren();
    let script_body = include_str!("../../../examples/task_scheduler.wren");
    let script = format!("{clock_wren}\n\n{script_body}");

    match vm.interpret("main", &script) {
        Ok(()) => {}
        Err(e) => eprintln!("Error: {e:?}"),
    }
}
