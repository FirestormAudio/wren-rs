//! Foreign objects own their Rust value: it is dropped exactly once.

use std::cell::Cell;

use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry};
use wren_core::vm::CWrenVm;
use wren_macros::{wren, wren_methods, WrenForeign};

thread_local! {
    static LIVE: Cell<i64> = const { Cell::new(0) };
    static MADE: Cell<i64> = const { Cell::new(0) };
}

#[derive(WrenForeign)]
struct Tracked {
    name: String,
}

impl Default for Tracked {
    fn default() -> Self {
        LIVE.with(|n| n.set(n.get() + 1));
        MADE.with(|n| n.set(n.get() + 1));
        Self {
            name: "tracked".repeat(10),
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        LIVE.with(|n| n.set(n.get() - 1));
    }
}

#[wren_methods]
impl Tracked {
    #[wren(getter)]
    fn size(&self) -> f64 {
        self.name.len() as f64
    }
}

/// The C VM only aligns foreign data to 8 bytes.
#[derive(Default, WrenForeign)]
#[repr(align(64))]
struct Aligned {
    value: f64,
}

#[wren_methods]
impl Aligned {
    #[wren(getter)]
    fn misalignment(&self) -> f64 {
        (std::ptr::from_ref(self) as usize % 64) as f64 + self.value
    }
}

fn vm() -> CWrenVm {
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    Tracked::register(&mut classes, &mut methods);
    Aligned::register(&mut classes, &mut methods);
    CWrenVm::with_foreign(|_| {}, None, None, methods, classes)
}

#[test]
fn values_are_dropped_exactly_once() {
    let mut vm = vm();
    let script = format!(
        "{}\nvar keep = Tracked.new()\nfor (i in 1..100) Tracked.new()\nSystem.gc()\nif (keep.size != 70) Fiber.abort(\"bad\")",
        Tracked::to_wren()
    );
    vm.interpret("main", &script).unwrap();
    assert_eq!(MADE.with(Cell::get), 101);
    assert!(LIVE.with(Cell::get) <= 2, "garbage was not dropped");
    drop(vm);
    assert_eq!(LIVE.with(Cell::get), 0);
}

#[test]
fn over_aligned_values_are_aligned() {
    let mut vm = vm();
    let script = format!(
        "{}\nfor (i in 1..20) if (Aligned.new().misalignment != 0) Fiber.abort(\"misaligned\")",
        Aligned::to_wren()
    );
    vm.interpret("main", &script).unwrap();
}
