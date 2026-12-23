//! What foreign classes do with this VM, and what Rust can do with values. The
//! classes, and what scripts see of them, are the same as for the C VM.

#![cfg(feature = "macros")]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

#[path = "../../../wren/tests/bindings/cases.rs"]
mod cases;
#[path = "../../../wren/tests/bindings/classes.rs"]
mod classes;
#[path = "../../../wren/tests/bindings/vector.rs"]
mod vector;

mod measure;

use std::cell::RefCell;
use std::rc::Rc;

use classes::{Counter, Echo, Node, Timer};
use vector::Vec2;
use wren::prelude::*;

type Output = Rc<RefCell<Vec<u8>>>;

fn vm(bindings: Bindings) -> (Vm, Output) {
    let output = Output::default();
    let out = output.clone();
    let vm = Vm::new(Config {
        write: Box::new(move |text| out.borrow_mut().extend_from_slice(text)),
        bindings,
        // Collect garbage as often as possible.
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..Config::default()
    });
    (vm, output)
}

fn take(output: &Output) -> String {
    String::from_utf8(output.take()).unwrap()
}

struct Script {
    vm: Vm,
    output: Output,
}

impl Script {
    fn new() -> Self {
        let bindings = Bindings::new()
            .add::<Echo>()
            .add::<Counter>()
            .add::<Node>()
            .add::<Timer>();
        let (mut vm, output) = vm(bindings);
        for class in [
            Echo::to_wren(),
            Counter::to_wren(),
            Node::to_wren(),
            Timer::to_wren(),
        ] {
            vm.interpret("main", &class).unwrap();
        }
        vm.interpret(
            "main",
            "var a = Counter.new(1, \"a\")\nvar b = Counter.new(2, \"b\")",
        )
        .unwrap();
        Self { vm, output }
    }

    fn run(&mut self, source: &str) -> String {
        self.vm.interpret("main", source).unwrap();
        take(&self.output)
    }

    /// What `expression` is, or the error it causes.
    fn eval(&mut self, expression: &str) -> String {
        let source = format!("System.write(Fiber.new {{ {expression} }}.try())");
        self.run(&source)
    }

    fn check(&mut self, cases: &[(&str, &str)]) {
        for (expression, expected) in cases {
            assert_eq!(self.eval(expression), *expected, "{expression}");
        }
    }
}

/// What a script prints that uses the class in the module `math`, which has no
/// source code.
fn run_with_vector(source: &str) -> (String, WrenResult<()>) {
    let (mut vm, output) = vm(Bindings::new().add::<Vec2>());
    let result = vm.interpret("main", source);
    (take(&output), result)
}

#[test]
fn rust_calls_functions_and_methods() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var area = Fn.new {|w, h| w * h }\nvar none = Fn.new { null }");
    let vm = &mut script.vm;
    let area: Function = vm.variable("main", "area")?.to()?;
    let none: Function = vm.variable("main", "none")?.to()?;
    for i in 0..100 {
        let size: f64 = vm.call(&area, (i, 0.5))?.to()?;
        assert_eq!(size, f64::from(i) / 2.0);
        assert_eq!(vm.call(&none, ())?.get::<Option<u8>>(), Some(None));
        // Functions ignore arguments that they have no parameters for.
        assert_eq!(vm.call(&none, (1, 2))?.kind(), wren::Kind::Null);
    }

    let list = vm.create(vec!["a", "b"])?;
    assert_eq!(vm.invoke(&list, "join(_)", (", ",))?.to::<&str>()?, "a, b");
    vm.invoke(&list, "[_]=(_)", (1, "c"))?;
    assert_eq!(vm.invoke(&list, "count", ())?.to::<u8>()?, 2);
    assert_eq!(list.get(vm)?.to::<Vec<&str>>()?, ["a", "c"]);
    assert_eq!(list.get(vm)?.get::<f64>(), None);

    let plus = vm.method("+(_)")?;
    for _ in 0..3 {
        let sum = vm.invoke(&list, &plus, (vec![(1, true)],))?;
        assert_eq!(sum.to::<List<'_>>()?.len(), 3);
    }
    Ok(())
}

#[test]
fn methods_belong_to_one_vm() -> Result<(), Error> {
    let [mut first, mut second] = [(); 2].map(|()| Script::new());
    let method = first.vm.method("onlyInFirst")?;
    let list = second.vm.create([1, 2])?;
    // This gets the same number in the second VM.
    second.vm.method("clear()")?;
    let error = second.vm.invoke(&list, &method, ()).unwrap_err();
    assert_eq!(error.to_string(), "The method belongs to another VM.");
    assert_eq!(second.vm.invoke(&list, "count", ())?.to::<u8>()?, 2);
    Ok(())
}

#[test]
fn every_kind_of_method_can_be_invoked() -> Result<(), Error> {
    let mut script = Script::new();
    script.run(
        "class Point {
  construct new(x) { _x = x }
  x { _x }
  x=(value) { _x = value }
  sum(a, b, c, d, e, f, g, h) { a + b + c + d + e + f + g + h + _x }
  static name { \"static\" }
}
var point = Point.new(1)
var function = Fn.new {|x| x + 1 }
var fiber = Fiber.new {|x| Fiber.yield(x + 2) }",
    );
    let vm = &mut script.vm;
    let mut check = |name: &str, signature: &str, expected: f64| -> Result<(), Error> {
        let receiver: Handle = vm.variable("main", name)?.to()?;
        let result = match signature.matches('_').count() {
            0 => vm.invoke(&receiver, signature, ())?,
            _ => vm.invoke(&receiver, signature, (7,))?,
        };
        assert_eq!(result.to::<f64>()?, expected, "{name}.{signature}");
        Ok(())
    };
    check("point", "x", 1.0)?;
    check("point", "x=(_)", 7.0)?;
    check("point", "x", 7.0)?;
    check("function", "call(_)", 8.0)?;
    check("fiber", "call(_)", 9.0)?;
    check("a", "value", 1.0)?;

    let point: Handle = vm.variable("main", "point")?.to()?;
    let signature = "sum(_,_,_,_,_,_,_,_)";
    let sum = vm.invoke(&point, signature, (1, 1, 1, 1, 1, 1, 1, 1))?;
    assert_eq!(sum.to::<u8>()?, 15);
    let class: Handle = vm.variable("main", "Point")?.to()?;
    assert_eq!(vm.invoke(&class, "name", ())?.to::<&str>()?, "static");
    let new = vm.invoke(&class, "new(_)", (3,))?.to::<Handle>()?;
    assert_eq!(vm.invoke(&new, "x", ())?.to::<u8>()?, 3);
    Ok(())
}

#[test]
fn calls_from_rust_report_what_is_wrong() {
    let mut script = Script::new();
    script.run(
        "var fail = Fn.new { Fiber.abort(\"no\") }
var object = Fn.new { Fiber.abort([1]) }
var yield = Fn.new { Fiber.yield(1) }
var suspend = Fn.new { Fiber.suspend() }
var two = Fn.new {|x, y| x }",
    );
    let vm = &mut script.vm;
    let mut call = |name: &str| {
        let function: Function = vm.variable("main", name)?.to()?;
        vm.call(&function, ("x",))?.to::<f64>()
    };
    for (name, expected) in [
        ("fail", "no\n[main line 1] in <block>"),
        ("object", "[error object]\n[main line 2] in <block>"),
        ("yield", "The function yielded instead of returning."),
        ("suspend", "The function yielded instead of returning."),
        ("two", "Function expects more arguments."),
        ("a", "The value must be a function."),
        (
            "missing",
            "There is no variable 'missing' in module 'main'.",
        ),
    ] {
        assert_eq!(call(name).unwrap_err().to_string(), expected, "{name}");
    }
    assert!(matches!(call("yield"), Err(Error::Yielded)));
    assert!(vm.variable("other", "x").is_err());

    let list = vm.create(Vec::<f64>::new()).unwrap();
    for (signature, expected) in [
        ("add(_,_)", "add(_,_) has 2 parameters, not 1."),
        ("foo(_)", "List does not implement 'foo(_)'."),
        ("a\0(_)", "List does not implement 'a\0(_)'."),
        ("removeAt(_)", "Index out of bounds."),
    ] {
        let error = vm.invoke(&list, signature, (1,)).unwrap_err();
        assert_eq!(error.to_string(), expected);
    }
    // The VM still works.
    vm.invoke(&list, "add(_)", (1,)).unwrap();
    assert_eq!(list.get(vm).unwrap().to::<Vec<u8>>().unwrap(), [1]);
}

#[test]
fn a_fiber_of_a_call_that_yielded_has_ended() {
    let mut script = Script::new();
    script.run("var kept\nvar x = 1\nvar f = Fn.new {\nvar y = 2\nx = Fn.new { y }\nkept = Fiber.current\nFiber.yield()\nx = 3\n}");
    let vm = &mut script.vm;
    let f: Function = vm.variable("main", "f").unwrap().to().unwrap();
    assert!(matches!(vm.call(&f, ()), Err(Error::Yielded)));
    script.check(&[
        ("kept.isDone", "true"),
        ("kept.transfer()", "Cannot transfer to a finished fiber."),
        ("kept.call()", "Cannot call a finished fiber."),
        // Its variables are still there.
        ("x.call()", "2"),
    ]);
}

#[test]
fn rust_passes_and_borrows_objects() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var id = Fn.new {|node| node.id }");
    let vm = &mut script.vm;
    let id: Function = vm.variable("main", "id")?.to()?;
    assert_eq!(vm.call(&id, (Node { id: 9 },))?.to::<u16>()?, 9);

    let counter: Handle = vm.variable("main", "a")?.to()?;
    counter.get(vm)?.to::<RefMut<'_, Counter>>()?.value = 5.0;
    let value = counter.get(vm)?;
    let first: Ref<'_, Counter> = value.to()?;
    assert!(value.to::<Ref<'_, Counter>>().is_ok());
    let error = value.to::<RefMut<'_, Counter>>().unwrap_err().to_string();
    assert_eq!(error, "Counter is already in use.");
    assert_eq!(first.value, 5.0);
    drop(first);
    assert_eq!(vm.invoke(&counter, "value", ())?.to::<f64>()?, 5.0);
    Ok(())
}

#[test]
fn a_class_must_be_declared_before_rust_makes_objects() {
    let mut vm = Vm::new(Config {
        bindings: Bindings::new().add::<Node>(),
        ..Config::default()
    });
    let check = |vm: &mut Vm, expected: &str| {
        let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
        assert_eq!(error, expected);
    };
    check(&mut vm, "There is no module 'main'.");
    vm.interpret("main", "").unwrap();
    check(&mut vm, "There is no variable 'Node' in module 'main'.");
    vm.interpret("main", "class Node {}").unwrap();
    check(&mut vm, "Node is not bound to a foreign class.");
    vm.interpret("other", "foreign class Node {}\nclass B {}")
        .unwrap();
    vm.interpret("main", "Node = 1").unwrap();
    check(&mut vm, "Node is not bound to a foreign class.");

    let mut without = Vm::new(Config::default());
    without.interpret("main", "").unwrap();
    check(&mut without, "There is no binding of Node.");
}

#[test]
fn handles_keep_values_alive_until_they_are_dropped() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var calls = 0\nvar timer = Timer.new()");
    script.run("timer.start(Fn.new { calls = calls + 1 })\ntimer.keep(\"a\" + \"b\")");
    script.run("timer.keep([1])\nSystem.gc()\nfor (i in 1..100) \"x\" * i");
    script.check(&[("timer.kept", "[ab, [1]]")]);

    let vm = &mut script.vm;
    let timer: Handle = vm.variable("main", "timer")?.to()?;
    let callback = timer.get(vm)?.to::<Ref<'_, Timer>>()?.callback.clone();
    let callback = callback.unwrap();
    for _ in 0..3 {
        vm.call(&callback, ())?;
    }
    script.check(&[("calls", "3")]);
    // The object has handles, one of which refers to itself.
    script.run("timer.keep(timer)\ntimer.stop()\ntimer.keep(timer)\ntimer = null\nSystem.gc()");
    // Objects with handles that are garbage release them while collecting.
    script.run("for (i in 1..100) {\nvar t = Timer.new()\nt.keep([i])\nt.start(Fn.new { t })\n}");
    script.run("for (i in 1..100) Timer.new().keep([i])\nSystem.gc()\nSystem.gc()");
    Ok(())
}

#[test]
fn a_handle_can_outlive_its_vm_but_is_useless() {
    let (handle, function) = {
        let mut script = Script::new();
        script.run("var f = Fn.new { 1 }");
        let handle = script.vm.create("text").unwrap();
        let function: Function = script.vm.variable("main", "f").unwrap().to().unwrap();
        (handle, function)
    };
    let mut other = Script::new();
    let vm = &mut other.vm;
    let kept = vm.create("kept").unwrap();
    let list = vm.create(Vec::<u8>::new()).unwrap();
    let errors = [
        handle.get(vm).unwrap_err(),
        vm.invoke(&handle, "count", ()).unwrap_err(),
        vm.call(&function, ()).unwrap_err(),
        vm.create(&handle).unwrap_err(),
        vm.create(vec![function.clone()]).unwrap_err(),
        vm.invoke(&list, "add(_)", (&handle,)).unwrap_err(),
        vm.list_mut(&handle).err().unwrap(),
        vm.list_mut(&list).unwrap().push(&handle).unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.to_string(), "The handle belongs to another VM.");
    }
    // They still work together, and don't release those of the other VM.
    let copy = handle.clone();
    drop((handle, function, copy));
    assert_eq!(kept.get(vm).unwrap().to::<&str>().unwrap(), "kept");
}

#[test]
fn lists_and_maps_can_be_changed() -> Result<(), Error> {
    let mut script = Script::new();
    let vm = &mut script.vm;
    let list = vm.create(["a", "b"])?;
    let mut change = vm.list_mut(&list)?;
    change.push(1.5)?;
    change.set(0, Node { id: 3 })?;
    let error = change.set(3, ()).unwrap_err().to_string();
    assert!(error.contains("out of bounds"), "{error}");
    let items = list.get(vm)?.to::<List<'_>>()?;
    assert_eq!(items.get(0).unwrap().to::<Ref<'_, Node>>()?.id, 3);
    assert_eq!(format!("{:?}", items.get(1).unwrap()), "\"b\"");
    assert_eq!(items.get(2).unwrap().to::<f64>()?, 1.5);
    assert!(items.get(3).is_none());

    vm.interpret("main", "var map = {\"a\": 1, 2: 3}")?;
    let map: Handle = vm.variable("main", "map")?.to()?;
    let mut change = vm.map_mut(&map)?;
    change.insert("a", "new")?;
    change.insert(4, vec![5])?;
    let error = change.insert(vec![1], 1).unwrap_err().to_string();
    assert_eq!(error, "Key must be a value type.");
    let entries = map.get(vm)?.to::<Map<'_>>()?;
    assert_eq!(entries.len(), 3);
    assert_eq!(entries.get("a").unwrap().to::<&str>()?, "new");
    assert!(entries.get("b").is_none());

    let error = vm.list_mut(&map).err().unwrap().to_string();
    assert_eq!(error, "The value must be a list.");
    let error = vm.map_mut(&list).err().unwrap().to_string();
    assert_eq!(error, "The value must be a map.");
    // The error is not left behind.
    script.check(&[("1", "1")]);
    Ok(())
}

#[test]
fn values_say_what_they_are() -> Result<(), Error> {
    use wren::Kind;
    let mut script = Script::new();
    script.run("class Point {\nconstruct new() {}\n}");
    script.run("var values = [null, true, 0/0, \"\", [], {}, Fn.new {}, a, 1..2, List, Fiber.current, Point.new()]");
    let values: List<'_> = script.vm.variable("main", "values")?.to()?;
    let kinds: Vec<_> = values.iter().map(Value::kind).collect();
    let expected = [
        Kind::Null,
        Kind::Bool,
        Kind::Num,
        Kind::String,
        Kind::List,
        Kind::Map,
        Kind::Function,
        Kind::Foreign,
        Kind::Other,
        Kind::Other,
        Kind::Other,
        Kind::Other,
    ];
    assert_eq!(kinds, expected);
    Ok(())
}

/// Such a number could look like an object.
#[test]
fn a_nan_with_other_bits_is_still_a_nan() {
    let mut script = Script::new();
    for bits in [0xfffc_0000_0000_1000, 0x7ffc_0000_0000_0001, u64::MAX] {
        let nan = script.vm.create(f64::from_bits(bits)).unwrap();
        let value = nan.get(&script.vm).unwrap().to::<f64>();
        assert!(value.unwrap().is_nan());
    }
}
