//! Lets instructions fail for memory all the time, and then moves as many objects as
//! possible. A reference that [`Vm::compact`] forgets then soon refers to nothing, or
//! to another object, which debug builds detect.

use core::cell::Cell;
use std::string::{String, ToString as _};
use std::vec::Vec;

use super::*;
use crate::error::Error;
use crate::host::{Bindings, Function as WrenFunction, Handle};
use crate::vm::{Config, Vm};

std::thread_local! {
    /// How often something fails in VMs that this thread creates. 0 for never.
    static PERIOD: Cell<usize> = const { Cell::new(0) };
}

/// A script lets everything move by creating a list with this many items.
const TRIGGER: usize = 1234;

#[derive(Default)]
pub(crate) struct Stress {
    period: usize,
    count: Cell<usize>,
    has_triggered: Cell<bool>,
    is_active: bool,
    /// Whether Rust code creates something. It can't run again.
    is_paused: bool,
    /// How often objects were moved.
    moves: usize,
}

impl Stress {
    pub(crate) fn start(&mut self) {
        self.is_active = self.period != 0;
    }

    /// Nothing fails until it starts again. Returns whether it was active.
    pub(crate) fn stop(&mut self) -> bool {
        core::mem::take(&mut self.is_active)
    }

    pub(crate) fn restore(&mut self, is_active: bool) {
        self.is_active = is_active;
    }

    pub(super) fn pause(&mut self, is_paused: bool) {
        self.is_paused = is_paused;
    }

    pub(super) fn is_failure(&self, bytes: usize) -> bool {
        if !self.is_active || self.is_paused {
            return false;
        }
        if bytes == TRIGGER * size_of::<Value>() {
            // It works when it runs again.
            self.has_triggered.set(!self.has_triggered.get());
            return self.has_triggered.get();
        }
        self.count.set(self.count.get() + 1);
        self.count.get().is_multiple_of(self.period)
    }
}

impl Heap {
    /// Start if this thread wants that. The first objects are then not in the first
    /// chunks, so that they move as well.
    pub(crate) fn start_stress(&mut self) {
        self.stress.period = PERIOD.get();
        if self.stress.period != 0 {
            self.fill();
        }
    }

    /// Fill all free slots with garbage, so that new objects get new chunks. After the
    /// next collection, there is free memory before them.
    fn fill(&mut self) {
        macro_rules! fill {
            ($($arena:ident $new:ident $type:ident,)*) => {
                $(
                    self.$new($type::default());
                    for _ in 0..self.$arena.free_slots() / size_of::<$type>() {
                        self.$new($type::default());
                    }
                )*
            };
        }
        fill! {
            strings new_str Str, lists new_list List, maps new_map Map, ranges new_range Range,
            closures new_closure Closure, upvalues new_upvalue Upvalue, classes new_class Class,
            fibers new_fiber Fiber, foreigns new_foreign Foreign,
        }
        let class = self.new_class(Class::default());
        for count in 0..5 {
            self.new_instance(class, count);
            let stride = usize::from(count) + 1;
            for _ in 0..self.instances.free_slots(stride) / (stride * size_of::<u64>()) {
                self.new_instance(class, count);
            }
        }
    }
}

impl Vm {
    /// Move what can move, after a collection.
    pub(crate) fn stress(&mut self, running: &mut Id<Closure>) {
        if self.heap.stress.period == 0 {
            return;
        }
        let before = self.heap.stress.moves;
        while self.compact(Some(running)) {
            self.heap.stress.moves += 1;
        }
        // Without that, there would be more and more chunks.
        if self.heap.stress.moves != before {
            self.heap.fill();
        }
    }
}

const SCRIPT: &str = r#"
class Shape {
  construct new(name) {
    _name = name
    _parts = [name, {name: 1..2}]
  }
  name { _name }
  parts { _parts }
  describe(x) { "%(_name) %(x) %(_parts[1].count)" }
  static create(name) { Shape.new(name) }
}
class Square is Shape {
  construct new(size) {
    super("square")
    _size = size
    _twice = size * 2
  }
  describe(x) { super.describe(x) + " %(_size) %(_twice)" }
  size { _size }
}
foreign class Rust {
  foreign static call(body, value)
}

// Suspended fibers, with open upvalues and functions that wait.
var fibers = []
for (i in 1..5) {
  var sum = "s"
  var deep
  deep = Fn.new {|n|
    var text = "level %(n)"
    if (n > 0) return [text, deep.call(n - 1)]
    while (true) {
      sum = sum + "%(i)"
      Fiber.yield([text, sum])
    }
  }
  fibers.add(Fiber.new { deep.call(3) })
}

// Lets everything move, and then takes the place of what moved.
var allocate = Fn.new {|x|
  var trigger = List.filled(1234, x)
  var list = (1..40).map {|i| [i, "%(x) %(i)", i..i, Fn.new { x }, {}] }.toList
  return "%(trigger[-1]) %(list[-1][1]) %(list[-1][3].call())"
}
// What is new at each of these calls waits while it moves.
var wait = Fn.new {|n|
  var text = ""
  var outer = Fn.new {|x|
    var inner = Fn.new { allocate.call(x) + " %(n)" }
    return inner.call() + " %(x) %(n) outer"
  }
  text = text + outer.call("x%(n)")
  // In a fiber that waits for another one.
  var caller = Fn.new {
    var calls = 0
    var count = Fn.new { calls = calls + 1 }
    var inner = Fn.new { Fiber.new { allocate.call("fiber") }.call() + " %(n)" }
    var result = inner.call()
    count.call()
    return Fn.new { "%(result) %(n) %(calls) caller" }.call()
  }
  text = text + caller.call()
  // In a fiber that waits for Rust. Then nothing may move.
  var fiber = Fiber.new {
    var fromRust = Rust.call(Fn.new {|x| allocate.call(x) + " %(n)" }, "rust")
    return "%(fromRust) %(n)"
  }
  return text + fiber.call()
}

var shapes = []
var counters = []
var table = {}
var round = Fn.new {|n|
  var garbage = []
  for (i in 1..30) {
    garbage.add([Square.new(i), "%(n) %(i)", i..n, Fn.new { i }, {i: n}])
  }
  shapes.add(n % 2 == 0 ? Square.new(n) : Shape.create("shape %(n)"))
  var count = 0
  counters.add(Fn.new { count = count + n })
  table["key %(n)"] = shapes[-1]
  table[n..n + 1] = garbage[n % 30][1]
  var total = 0
  for (counter in counters) total = total + counter.call()
  var seen = fibers.map {|fiber| fiber.call()[1] }.toList
  // Rust waits for this, and nothing may move.
  var fromRust = Rust.call(Fn.new {|x|
    var list = (1..40).map {|i| "%(x) %(i)" }.toList
    return list[-1] + shapes[0].name
  }, "n%(n)")
  System.print(wait.call(n))
  var error = Fiber.new { shapes[0].missing(garbage) }.try()
  System.print("%(total) %(seen) %(fromRust) %(error)")
  for (shape in shapes) System.print("%(shape.describe(n)) %(shape.parts) %(shape is Square)")
  for (i in 0..n) System.print("%(table["key %(i)"]) %(table[i..i + 1])")
  return shapes[-1]
}
"#;

/// What the script prints, and how often objects were moved.
fn run_script(period: usize) -> (String, usize) {
    PERIOD.set(period);
    let mut bindings = Bindings::new();
    bindings.class("main", "Rust").bind_vm_method(
        true,
        "call(_,_)",
        "call(body, value)",
        |mut call| {
            let (body, value): (WrenFunction, Handle) = (call.arg(1)?, call.arg(2)?);
            let result: Handle = call.vm().call(&body, (value,))?.to()?;
            call.returns(result)
        },
    );
    let output = Rc::new(core::cell::RefCell::new(String::new()));
    let written = output.clone();
    let mut vm = Vm::new(Config {
        bindings,
        // Other collections would free what fills the first chunks.
        initial_heap_size: usize::MAX,
        min_heap_size: usize::MAX,
        write: Box::new(move |text| {
            written
                .borrow_mut()
                .push_str(core::str::from_utf8(text).unwrap());
        }),
        ..Config::default()
    });
    PERIOD.set(0);
    vm.interpret("main", SCRIPT).unwrap();
    let round: WrenFunction = vm.variable("main", "round").unwrap().to().unwrap();
    let describe = vm.method("describe(_)").unwrap();
    let mut results = Vec::new();
    for n in 0..6 {
        let shape: Handle = vm.call(&round, (n,)).unwrap().to().unwrap();
        results.push(shape);
        for shape in &results {
            let text: String = vm
                .invoke(shape, &describe, ("Rust",))
                .unwrap()
                .to()
                .unwrap();
            output.borrow_mut().push_str(&text);
            let name: String = vm.invoke(shape, "name", ()).unwrap().to().unwrap();
            output.borrow_mut().push_str(&name);
        }
    }
    let error = vm.interpret("main", "Fn.new { shapes[1].missing }.call()");
    let Err(Error::Runtime(error)) = error else {
        panic!("there is an error");
    };
    let output = output.take() + &error.to_string();
    (output, vm.heap.stress.moves)
}

#[test]
fn moved_objects_stay_the_same() {
    let (expected, moves) = run_script(0);
    assert_eq!(moves, 0);
    assert!(expected.contains("n5 40square"), "{expected}");
    // An instruction can need several allocations. If all of them fail in turn, it never
    // ends, so the period can't be much shorter.
    for period in [13, 50] {
        let (output, moves) = run_script(period);
        assert!(moves > 5, "period {period}: {moves}");
        assert_eq!(output, expected, "period {period}");
    }
}
