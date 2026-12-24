//! Stepping through scripts, and what the debugger sees of them.

#![cfg(all(feature = "debugger", feature = "macros"))]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write;
use std::rc::Rc;

use wren::debugger::{Debugger, Event, Flow, Frame, Paused};
use wren::prelude::*;

/// Foreign methods that call Wren code.
#[derive(WrenForeign, Default)]
struct Rust {}

#[wren_methods]
impl Rust {
    #[wren(static)]
    fn call(vm: &mut Vm, body: Function) -> Result<Handle, Error> {
        vm.call(&body, ())?.to()
    }

    #[wren(static)]
    fn attach(vm: &mut Vm) {
        let log = Rc::new(RefCell::new(Vec::new()));
        vm.attach_debugger(Box::new(Follower {
            log,
            look: Look::Lines,
            breakpoint: 0,
            flows: VecDeque::new(),
        }));
    }

    #[wren(static)]
    fn detach(vm: &mut Vm) {
        vm.detach_debugger();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// The lines where it stops.
    Lines,
    /// Also the local variables and those of outer functions.
    Variables,
    /// All functions that wait.
    Stack,
}

/// Stops at a breakpoint, at the end of steps, and at errors.
struct Follower {
    log: Rc<RefCell<Vec<String>>>,
    look: Look,
    breakpoint: u32,
    /// How to go on after each stop.
    flows: VecDeque<Flow>,
}

fn show(value: Value<'_>, paused: &Paused<'_>) -> String {
    let fields: Vec<_> = paused
        .fields(value)
        .map(|(name, value)| format!("{}: {value:?}", name.unwrap_or("?")))
        .collect();
    if fields.is_empty() {
        format!("{value:?}")
    } else {
        format!("{}({})", paused.class_name(value), fields.join(", "))
    }
}

fn place(frame: Frame<'_>) -> String {
    format!("{}:{} {}", frame.module(), frame.line(), frame.function())
}

impl Debugger for Follower {
    fn event(&mut self, event: Event, paused: &Paused<'_>) -> Flow {
        let mut text = match event {
            Event::Line { is_step, .. } => {
                if !is_step && paused.line() != self.breakpoint {
                    return Flow::Pass;
                }
                String::new()
            }
            Event::Error { is_caught } => format!(
                "{}error {:?} in ",
                if is_caught { "caught " } else { "" },
                paused.error().unwrap()
            ),
            _ => unreachable!(),
        };
        match self.look {
            Look::Lines => text += &place(paused.frame()),
            Look::Variables => {
                write!(text, "{}:", paused.line()).unwrap();
                for (name, value) in paused.frame().locals() {
                    write!(text, " {name}={}", show(value, paused)).unwrap();
                }
                for (name, value) in paused.frame().upvalues() {
                    write!(text, " ^{name}={}", show(value, paused)).unwrap();
                }
            }
            Look::Stack => {
                let fibers = paused.fibers().map(|fiber| {
                    let frames: Vec<_> = fiber.frames().map(place).collect();
                    frames.join(" < ")
                });
                text += &fibers.collect::<Vec<_>>().join(" | ");
            }
        }
        self.log.borrow_mut().push(text);
        self.flows.pop_front().unwrap_or(Flow::Continue)
    }
}

fn config() -> Config {
    Config {
        bindings: Bindings::new().add::<Rust>(),
        load_module: Some(Box::new(|name| {
            (name == "other").then(|| "var x = 1\nvar y = 2\n".into())
        })),
        ..Config::default()
    }
}

/// Runs a script and returns what the debugger saw. Does it again with a garbage
/// collection at every safe point.
fn debug(look: Look, breakpoint: u32, flows: &[Flow], source: &str) -> Vec<String> {
    let strict = Config {
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..config()
    };
    let [log, other] = [config(), strict].map(|config| {
        let mut vm = Vm::new(config);
        vm.interpret("main", &Rust::to_wren()).unwrap();
        let log = Rc::new(RefCell::new(Vec::new()));
        vm.attach_debugger(Box::new(Follower {
            log: log.clone(),
            look,
            breakpoint,
            flows: flows.iter().copied().collect(),
        }));
        let _ = vm.interpret("main", source);
        assert!(vm.detach_debugger().is_some());
        log.take()
    });
    assert_eq!(log, other);
    log
}

use Flow::{StepIn, StepOut, StepOver};

#[test]
fn steps_go_into_over_and_out_of_functions() {
    let source = "class A {
  static outer(x) {
    var y = inner(x)
    return y
  }
  static inner(x) {
    return x + 1
  }
}
var a = A.outer(1)
var b = 2
var c = 3";
    assert_eq!(
        debug(Look::Lines, 10, &[StepIn; 20], source),
        [
            "main:10 (script)",
            "main:3 outer(_)",
            "main:7 inner(_)",
            "main:4 outer(_)",
            "main:11 (script)",
            "main:12 (script)",
        ]
    );
    assert_eq!(
        debug(Look::Lines, 10, &[StepOver; 20], source),
        ["main:10 (script)", "main:11 (script)", "main:12 (script)"]
    );
    assert_eq!(
        debug(Look::Lines, 3, &[StepOver; 20], source),
        [
            "main:3 outer(_)",
            "main:4 outer(_)",
            "main:11 (script)",
            "main:12 (script)"
        ]
    );
    assert_eq!(
        debug(Look::Lines, 7, &[StepOut, StepOut], source),
        ["main:7 inner(_)", "main:4 outer(_)", "main:11 (script)"]
    );
    assert_eq!(debug(Look::Lines, 7, &[], source), ["main:7 inner(_)"]);
}

#[test]
fn passing_keeps_a_step_and_continuing_ends_it() {
    struct Test(Vec<(u32, bool)>, Rc<RefCell<Vec<(u32, bool)>>>, Flow);
    impl Debugger for Test {
        fn event(&mut self, event: Event, paused: &Paused<'_>) -> Flow {
            let Event::Line { is_step, .. } = event else {
                unreachable!()
            };
            self.0.push((paused.line(), is_step));
            *self.1.borrow_mut() = self.0.clone();
            match paused.line() {
                4 => StepOver,
                2 => self.2,
                _ => Flow::Pass,
            }
        }
    }
    let source = "var f = Fn.new {\n  1 + 1\n}\nf.call()\n1 + 2\n1 + 3";
    let steps = |flow| {
        let log = Rc::default();
        let mut vm = Vm::new(config());
        vm.attach_debugger(Box::new(Test(Vec::new(), Rc::clone(&log), flow)));
        vm.interpret("main", source).unwrap();
        log.take()
    };
    let lines = |ends| {
        // The function ends in line 3. The script also stores it there.
        [
            (1, false),
            (3, false),
            (4, false),
            (2, false),
            (3, false),
            (5, ends),
            (6, false),
        ]
    };
    assert_eq!(steps(Flow::Pass), lines(true));
    assert_eq!(steps(Flow::Continue), lines(false));
}

#[test]
fn each_iteration_of_a_loop_in_one_line_is_an_event() {
    let source = "var i = 0\nwhile (i < 3) i = i + 1\nvar end = 1";
    let log = debug(Look::Lines, 2, &[], source);
    assert_eq!(log, ["main:2 (script)"; 4]);
    let log = debug(
        Look::Lines,
        1,
        &[StepOver; 9],
        "for (i in 1..2) {\n  i\n}\n1",
    );
    assert_eq!(
        log,
        [1, 2, 1, 2, 1, 4].map(|line| format!("main:{line} (script)"))
    );
}

#[test]
fn closures_and_their_variables() {
    let source = "var make = Fn.new {|start|
  var count = start
  return Fn.new {|by|
    count = count + by
    var next = count
    return next
  }
}
var add = make.call(10)
add.call(1)
add.call(2)";
    assert_eq!(
        debug(
            Look::Variables,
            4,
            &[StepIn, StepIn, Flow::Continue],
            source
        ),
        [
            "4: by=1 ^count=10",
            "5: by=1 ^count=11",
            "6: by=1 next=11 ^count=11",
            "4: by=2 ^count=11",
        ]
    );
    // One that is still on the stack.
    let source = "{
  var a = 1
  var f = Fn.new {
    a = a + 1
    return a
  }
  a = 5
  f.call()
}";
    assert_eq!(debug(Look::Variables, 5, &[], source), ["5: ^a=6"]);
}

#[test]
fn variables_are_right_at_every_line() {
    // Code that is loaded without a debugger puts results into variables directly,
    // and leaves out copies of variables and constants.
    let source = "class A {
  static f(a, b) {
    var c = a + b
    var d = a
    a = c
    {
      var e = b * d
      var a = \"inner\"
      b = e
      c = a
    }
    var g = d
    d = 7
    for (i in 1..2) {
      var h = i + g
      b = h
    }
    return g
  }
}
A.f(1, 2)";
    let flows = [StepOver; 30];
    assert_eq!(
        debug(Look::Variables, 3, &flows, source),
        [
            "3: a=1 b=2",
            "4: a=1 b=2 c=3",
            "5: a=1 b=2 c=3 d=1",
            "7: a=3 b=2 c=3 d=1",
            "8: e=2 a=3 b=2 c=3 d=1",
            "9: a=\"inner\" e=2 a=3 b=2 c=3 d=1",
            "10: a=\"inner\" e=2 a=3 b=2 c=3 d=1",
            "12: a=3 b=2 c=\"inner\" d=1",
            "13: a=3 b=2 c=\"inner\" d=1 g=1",
            "14: a=3 b=2 c=\"inner\" d=7 g=1",
            "15: i=1 a=3 b=2 c=\"inner\" d=7 g=1",
            "16: h=2 i=1 a=3 b=2 c=\"inner\" d=7 g=1",
            "14: a=3 b=2 c=\"inner\" d=7 g=1",
            "15: i=2 a=3 b=2 c=\"inner\" d=7 g=1",
            "16: h=3 i=2 a=3 b=2 c=\"inner\" d=7 g=1",
            "14: a=3 b=3 c=\"inner\" d=7 g=1",
            "18: a=3 b=3 c=\"inner\" d=7 g=1",
        ]
    );
}

#[test]
fn fibers() {
    let source = "var f = Fiber.new {
  Fiber.yield(1)
  2
}
var a = f.call()
var b = f.call()
var c = 3";
    assert_eq!(
        debug(Look::Stack, 5, &[StepIn; 20], source),
        [
            "main:5 (script)",
            "main:2 <block> | main:5 (script)",
            "main:6 (script)",
            "main:3 <block> | main:6 (script)",
            "main:4 <block> | main:6 (script)",
            "main:7 (script)",
        ]
    );
    assert_eq!(
        debug(Look::Lines, 5, &[StepOver; 20], source),
        ["main:5 (script)", "main:6 (script)", "main:7 (script)"]
    );
    // Also if the fiber yields.
    assert_eq!(
        debug(Look::Lines, 2, &[StepOver, Flow::Continue], source),
        ["main:2 <block>", "main:6 (script)"]
    );
}

#[test]
fn imports_and_class_bodies() {
    let source = "import \"other\" for x
class A {
  foreign_ { 1 }
  static make() { 2 }
}
class B is A {
  construct new() {
    _x = 1
  }
}
var b = B.new()
var end = x";
    assert_eq!(
        debug(
            Look::Stack,
            1,
            &[StepIn; 20],
            &source.replace("foreign_", "g")
        ),
        [
            "main:1 (script)",
            "other:1 (script) < main:1 (script)",
            "other:2 (script) < main:1 (script)",
            "main:2 (script)",
            "main:3 (script)",
            "main:4 (script)",
            "main:6 (script)",
            "main:9 (script)",
            "main:11 (script)",
            // The compiler adds a method that creates the object.
            "main:9 new() < main:11 (script)",
            "main:8 init new() < main:9 new() < main:11 (script)",
            "main:9 init new() < main:9 new() < main:11 (script)",
            "main:12 (script)",
        ]
    );
}

#[test]
fn getters_and_setters_have_lines() {
    let source = "class A {
  construct new() {}
  x {
    return _x
  }
  x=(value) {
    _x = value
  }
}
var a = A.new()
a.x = 1
a.x";
    assert_eq!(
        debug(Look::Lines, 11, &[StepIn; 4], source),
        [
            "main:11 (script)",
            "main:7 x=(_)",
            "main:8 x=(_)",
            "main:12 (script)",
            "main:4 x"
        ]
    );
}

#[test]
fn errors() {
    let source = "class A {
  static f(x) {
    var y = x
    return y.foo
  }
}
Fiber.new { A.f(1) }.try()
Fiber.new { Fiber.abort(\"no\") }.try()
Fn.new { [1].insert(5, 1) }.call()
var never = 1";
    assert_eq!(
        debug(Look::Stack, 0, &[], source),
        [
            "caught error \"Num does not implement 'foo'.\" in \
             main:4 f(_) < main:7 <block> | main:7 (script)",
            "caught error \"no\" in main:8 <block> | main:8 (script)",
            "error \"Index out of bounds.\" in main:9 <block> < main:9 (script)",
        ]
    );
    let log = debug(Look::Variables, 0, &[], source);
    assert_eq!(
        log[0],
        "caught error \"Num does not implement 'foo'.\" in 4: x=1 y=1"
    );
    // In a built-in method.
    let source = "[1].map {|x| x.foo }.toList";
    assert_eq!(
        debug(Look::Stack, 0, &[], source),
        ["error \"Num does not implement 'foo'.\" in main:1 <block> < main:1 (script)"]
    );
}

#[test]
fn calls_through_rust() {
    let source = "// Rust is a class with foreign methods.
var f = Fn.new {
  var a = 1
  return a
}
var b = Rust.call(f)
var c = Rust.call { Rust.call(f) }
Rust.call { 1.foo }";
    assert_eq!(
        debug(Look::Stack, 6, &[StepIn, StepIn, StepOut, StepOver], source),
        [
            "main:6 (script)",
            "main:3 <block> | main:6 (script)",
            "main:4 <block> | main:6 (script)",
            "main:7 (script)",
            "main:8 (script)",
            // Only once, although each call through Rust fails.
            "error \"Num does not implement 'foo'.\" in main:8 <block> | main:8 (script)",
        ]
    );
    let source = source.replace("1.foo", "f.call()");
    assert_eq!(
        debug(Look::Stack, 4, &[], &source)[1],
        "main:4 <block> | main:7 <block> | main:7 (script)"
    );
    // The error is caught if something around the call from Rust catches it.
    let source = "// Rust is a class with foreign methods.
Fiber.new { Rust.call { 1.foo } }.try()";
    assert_eq!(
        debug(Look::Lines, 0, &[], source),
        ["caught error \"Num does not implement 'foo'.\" in main:2 <block>"]
    );
}

/// Writes down what it sees at line 9.
struct FieldNames(Rc<RefCell<String>>);
impl Debugger for FieldNames {
    fn event(&mut self, _: Event, paused: &Paused<'_>) -> Flow {
        if paused.line() == 9 {
            let this = paused.frame().receiver();
            let names = paused.fields(this).map(|(name, _)| name.unwrap());
            let names: Vec<_> = names.collect();
            let variables = paused.frame().module_variables();
            let variables: Vec<_> = variables.map(|(name, _)| name).collect();
            *self.0.borrow_mut() = format!(
                "{} {names:?} {:?} {}",
                paused.class_name(this),
                paused.fields(this).next().unwrap().1,
                variables[variables.len() - 2..].join(" "),
            );
        }
        Flow::Pass
    }
}

#[test]
fn objects_show_their_fields() {
    let source = "class A {
  construct new(x) {
    _x = x
    _list = [x]
  }
  check() {
    var self = this
    return Fn.new {
      return _x
    }
  }
}
class B is A {
  construct new() {
    super(1)
    _y = \"y\"
  }
  y { _y }
}
B.new().check().call()";
    let seen = Rc::new(RefCell::new(String::new()));
    let mut vm = Vm::new(config());
    vm.attach_debugger(Box::new(FieldNames(seen.clone())));
    vm.interpret("main", source).unwrap();
    assert_eq!(*seen.borrow(), "B [\"_x\", \"_list\", \"_y\"] 1 A B");
}

#[test]
fn code_from_before_has_lines_but_no_variables() {
    let source = "var f = Fn.new {|x|\n  var y = x + 1\n  return y\n}";
    let mut vm = Vm::new(config());
    vm.interpret("main", source).unwrap();
    let log = Rc::new(RefCell::new(Vec::new()));
    vm.attach_debugger(Box::new(Follower {
        log: log.clone(),
        look: Look::Variables,
        breakpoint: 2,
        flows: [StepOver].into(),
    }));
    vm.interpret("main", "f.call(1)").unwrap();
    assert_eq!(*log.borrow(), ["2:", "3:"]);
}

#[test]
fn code_from_before_can_have_variables() {
    let source = "var f = Fn.new {|x|
  var y = x + 1
  return y
}
class A {
  construct new(x) {
    _x = x
  }
  x { _x }
}
var object = A.new(3)";
    let mut vm = Vm::new(Config {
        debug_info: true,
        ..config()
    });
    vm.interpret("main", source).unwrap();
    let log = Rc::new(RefCell::new(Vec::new()));
    vm.attach_debugger(Box::new(Follower {
        log: log.clone(),
        look: Look::Variables,
        breakpoint: 3,
        flows: [Flow::Continue].into(),
    }));
    vm.interpret("main", "f.call(1)").unwrap();
    assert_eq!(*log.borrow(), ["3: x=1 y=2"]);

    let seen = Rc::new(RefCell::new(String::new()));
    vm.attach_debugger(Box::new(FieldNames(seen.clone())));
    vm.interpret("main", "object.x").unwrap();
    assert_eq!(*seen.borrow(), "A [\"_x\"] 3 A object");
}

#[test]
fn a_foreign_method_can_attach_and_detach_it() {
    let mut vm = Vm::new(config());
    vm.interpret("main", &Rust::to_wren()).unwrap();
    let source = "// Rust is a class with foreign methods.
var log = []
for (i in 1..3) {
  Rust.attach()
  log.add(i)
  Rust.call {
    Rust.detach()
    log.add(i)
  }
  log.add(i)
}";
    vm.interpret("main", source).unwrap();
    let log: Vec<u32> = vm.variable("main", "log").unwrap().to().unwrap();
    assert_eq!(log, [1, 1, 1, 2, 2, 2, 3, 3, 3]);
    assert!(vm.detach_debugger().is_none());
}

#[test]
fn fibers_that_transfer_in_a_circle_can_be_looked_at() {
    let source = "var a
var b
a = Fiber.new { b.call() }
b = Fiber.new {
  a.transfer()
}
a.call()";
    // Fails, as `a` already runs, or waits. Only must not hang.
    debug(Look::Stack, 0, &[StepIn; 50], source);
}

/// Garbage is only collected when an instruction fails because of too little memory.
/// Then it runs again.
#[test]
fn instructions_that_run_again_are_one_event() {
    let lines = |max_heap_size| {
        let log = Rc::default();
        let mut vm = Vm::new(Config {
            max_heap_size,
            initial_heap_size: usize::MAX,
            min_heap_size: usize::MAX,
            ..Config::default()
        });
        vm.attach_debugger(Box::new(Follower {
            log: Rc::clone(&log),
            look: Look::Lines,
            breakpoint: 1,
            flows: vec![StepIn; 1_000_000].into(),
        }));
        // The call is the only instruction of its line.
        let source = "for (i in 1..500) {
              List.filled(
                2000, i
              )
            }";
        vm.interpret("main", source).unwrap();
        (log.take(), vm.stats().collections)
    };
    let (all, collections) = lines(usize::MAX);
    assert_eq!(collections, 0);
    assert!(all.len() > 4 * 500, "{}", all.len());
    for limit in (1_000_000..1_400_000).step_by(50_000) {
        let (lines, collections) = lines(limit);
        assert!(collections > 2, "{collections} with limit {limit}");
        assert!(lines == all, "limit {limit}");
    }
}

#[test]
fn code_can_be_freed_and_replaced_while_debugging() {
    let log = Rc::default();
    let mut vm = Vm::new(config());
    vm.attach_debugger(Box::new(Follower {
        log: Rc::clone(&log),
        look: Look::Variables,
        breakpoint: 3,
        flows: vec![StepOver; 1000].into(),
    }));
    for number in 0..100 {
        let source =
            format!("Fn.new {{|a|\n  var b{number} = a + 1\n  return b{number}\n}}.call({number})");
        vm.interpret("main", &source).unwrap();
        let stops = log.take();
        assert!(
            stops.contains(&format!("3: a={number} b{number}={}", number + 1)),
            "{stops:?}"
        );
    }
}
