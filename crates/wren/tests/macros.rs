//! The macros work for crates that only depend on `wren`.

use std::sync::{Arc, Mutex};

use wren::prelude::*;

#[derive(Clone, WrenForeign)]
#[wren_class(name = "Vector", module = "math")]
struct Vec2 {
    #[wren(getter)]
    x: f64,
    y: f64,
}

#[wren_methods]
impl Vec2 {
    #[wren(constructor)]
    fn new(x: f64, y: f64) -> WrenResult<Self> {
        if x.is_nan() || y.is_nan() {
            return Err("not a number".into());
        }
        Ok(Self { x, y })
    }

    #[wren(static, name = "unit")]
    fn make_unit() -> Self {
        Self { x: 1.0, y: 0.0 }
    }

    #[wren]
    fn plus(&self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    #[wren(getter)]
    fn y(&self) -> f64 {
        self.y
    }

    #[wren]
    fn scale(&mut self, factor: f64) {
        self.x *= factor;
        self.y *= factor;
    }

    #[wren]
    fn divide(&self, divisor: f64) -> Result<Self, String> {
        if divisor == 0.0 {
            return Err(format!("cannot divide by {divisor}"));
        }
        Ok(Self {
            x: self.x / divisor,
            y: self.y / divisor,
        })
    }
}

fn run(source: &str) -> (String, WrenResult<()>) {
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    Vec2::register(&mut classes, &mut methods);
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut vm = WrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        Some(Box::new(|name| (name == "math").then(Vec2::to_wren))),
        methods,
        classes,
    );
    let result = vm.interpret("main", &format!("import \"math\" for Vector\n{source}"));
    let output = output.lock().unwrap().clone();
    (output, result)
}

#[test]
fn a_class_in_its_own_module_with_another_name() {
    let (output, result) = run("var v = Vector.new(3, 4).plus(Vector.unit())
v.scale(2)
System.print([v.x, v.y])
System.print(v.divide(4).x)
System.print(v is Vector)");
    result.unwrap();
    assert_eq!(output, "[8, 8]\n2\ntrue\n");
}

#[test]
fn errors_from_constructors_and_methods_abort_the_fiber() {
    let (output, result) = run("System.print(Fiber.new { Vector.new(0/0, 1) }.try())
System.print(Fiber.new { Vector.new(\"a\", 1) }.try())
System.print(Fiber.new { Vector.unit().divide(0) }.try())");
    result.unwrap();
    let lines: Vec<_> = output.lines().collect();
    assert!(lines[0].contains("not a number"), "{output}");
    assert!(lines[1].contains("number"), "{output}");
    assert!(lines[2].contains("cannot divide by 0"), "{output}");
}
