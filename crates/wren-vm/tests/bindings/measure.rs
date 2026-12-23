//! Measures what calls between Wren and Rust cost. Run it with
//! `cargo test --release -p wren-vm --test bindings -- --ignored --nocapture`.

use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use wren::prelude::*;

#[derive(WrenForeign)]
struct Cost {
    value: f64,
}

#[wren_methods]
impl Cost {
    #[wren(constructor)]
    fn new() -> Self {
        Self { value: 0.0 }
    }

    #[wren(static)]
    fn nothing() {}

    #[wren(static)]
    fn add(a: f64, b: f64) -> f64 {
        a + b
    }

    #[wren]
    fn change(&mut self, by: f64) {
        self.value += by;
    }

    #[wren]
    fn change_with(&mut self, vm: &mut Vm, by: f64) {
        black_box(vm);
        self.value += by;
    }

    #[wren(static)]
    fn call(vm: &mut Vm, function: Function, value: f64) -> Result<f64, Error> {
        vm.call(&function, (value,))?.to()
    }
}

const COUNT: u32 = 3_000_000;

fn nanoseconds(mut action: impl FnMut()) -> f64 {
    let times = (0..7).map(|_| {
        let start = Instant::now();
        action();
        start.elapsed().as_secs_f64() * 1e9 / f64::from(COUNT)
    });
    times.fold(f64::INFINITY, f64::min)
}

#[test]
#[ignore = "a measurement"]
fn measure_calls() {
    let calls = Rc::new(Cell::new(0.0));
    let sum = calls.clone();
    let mut bindings = Bindings::new().add::<Cost>();
    bindings
        .class("main", "Closure")
        .static_method("add(_,_)", move |call| {
            sum.set(call.arg::<f64>(1)? + call.arg::<f64>(2)?);
            call.returns(sum.get())
        });
    let mut vm = Vm::new(Config {
        bindings,
        ..Config::default()
    });
    vm.interpret("main", &Cost::to_wren()).unwrap();
    vm.interpret("main", "foreign class Closure {\nforeign static add(a, b)\n}\nvar cost = Cost.new()\nvar f = Fn.new {|x| x }\nvar n = 1.5")
        .unwrap();
    let mut measure = |expression: &str| {
        let source = format!(
            "Fn.new {{\nvar c = cost\nvar C = Cost\nvar K = Closure\nvar g = f\nvar m = n\nfor (i in 1..{COUNT}) {{\n{expression}\n}}\n}}.call()"
        );
        nanoseconds(|| vm.interpret("main", &source).unwrap())
    };
    let empty = measure("");
    for expression in [
        "m.min(i)",
        "g.call(i)",
        "C.nothing()",
        "C.add(i, 2)",
        "c.change(i)",
        "c.change_with(i)",
        "K.add(i, 2)",
        "C.call(g, i)",
    ] {
        println!("{expression:16} {:5.1} ns", measure(expression) - empty);
    }
    let f: Function = vm.variable("main", "f").unwrap().to().unwrap();
    let time = nanoseconds(|| {
        for i in 0..COUNT {
            black_box(vm.call(&f, (i,)).unwrap());
        }
    });
    println!("{:16} {time:5.1} ns", "vm.call");
}
