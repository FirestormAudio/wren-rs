//! What foreign classes and calls from Rust do with the C VM.

#![forbid(unsafe_code)]

mod cases;
mod classes;
mod vector;

use std::cell::RefCell;
use std::rc::Rc;

use classes::{Counter, Echo, Node, Timer};
use vector::Vec2;
use wren::prelude::*;

struct Script {
    vm: WrenVm,
    output: Rc<RefCell<String>>,
}

impl Script {
    fn new() -> Self {
        let mut classes = ForeignClassRegistry::new();
        let mut methods = ForeignMethodRegistry::new();
        Echo::register(&mut classes, &mut methods);
        Counter::register(&mut classes, &mut methods);
        Node::register(&mut classes, &mut methods);
        Timer::register(&mut classes, &mut methods);
        let output = Rc::new(RefCell::new(String::new()));
        let out = output.clone();
        let mut vm = WrenVm::with_foreign(
            move |text| out.borrow_mut().push_str(text),
            None,
            None,
            methods,
            classes,
        );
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
        self.output.take()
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

#[test]
fn an_object_is_free_again_after_a_panic() {
    Script::new().check(&[
        ("a.panic()", "foreign method panicked"),
        ("a.rename(\"new\").name", "new"),
    ]);
}

#[test]
fn rust_calls_functions_and_methods() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var area = Fn.new {|w, h| w * h }\nvar none = Fn.new { null }");
    let vm = &mut script.vm;
    let area: Function = vm.variable("main", "area")?.to()?;
    let none: Function = vm.variable("main", "none")?.to()?;
    for i in 0..100 {
        assert_eq!(area.call(vm, (i, 0.5))?.to::<f64>()?, f64::from(i) / 2.0);
        assert_eq!(none.call(vm, ())?.get::<Option<u8>>(), Some(None));
    }

    let list = vm.create(vec!["a", "b"])?;
    let joined = list.invoke(vm, "join(_)", (", ",))?;
    assert_eq!(joined.to::<&str>()?, "a, b");
    list.invoke(vm, "[_]=(_)", (1, "c"))?;
    assert_eq!(list.invoke(vm, "count", ())?.to::<u8>()?, 2);
    assert_eq!(list.get(vm)?.to::<Vec<String>>()?, ["a", "c"]);
    assert_eq!(list.get(vm)?.get::<f64>(), None);

    let sum = list.invoke(vm, "+(_)", (vec![(1, true)],))?;
    assert_eq!(sum.to::<List<'_>>()?.len(), 3);
    Ok(())
}

struct Pairs(Vec<(Vec<u8>, u8)>);

impl IntoWren for Pairs {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.map(self.0)
    }
}

#[test]
fn calls_from_rust_report_what_is_wrong() {
    let mut script = Script::new();
    script.run(
        "var fail = Fn.new { Fiber.abort(\"no\") }
var yield = Fn.new { Fiber.yield(1) }
var two = Fn.new {|x, y| x }",
    );
    let vm = &mut script.vm;
    let mut call = |name: &str| {
        let function: Function = vm.variable("main", name)?.to()?;
        function.call(vm, ("x",))?.to::<f64>()
    };
    for (name, expected) in [
        ("fail", "no\n[main line 1] in"),
        ("yield", "The function yielded instead of returning."),
        ("two", "Function expects more arguments."),
        ("a", "The value must be a function."),
        (
            "missing",
            "There is no variable 'missing' in module 'main'.",
        ),
    ] {
        let error = call(name).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{name}: {error}");
    }

    let list = vm.create(Vec::<f64>::new()).unwrap();
    for (signature, expected) in [
        ("add(_,_)", "add(_,_) has 2 parameters, not 1."),
        ("foo(_)", "List does not implement 'foo(_)'."),
        ("a\0(_)", "\"a\\0(_)\" is not the signature of a method."),
    ] {
        let error = list.invoke(vm, signature, (1,)).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
    let error = vm.create(Pairs(vec![(vec![1], 2)])).unwrap_err();
    assert_eq!(error.to_string(), "Key must be a value type.");
    // The VM still works.
    list.invoke(vm, "add(_)", (1,)).unwrap();
    assert_eq!(list.get(vm).unwrap().to::<Vec<u8>>().unwrap(), [1]);
}

#[test]
fn rust_passes_and_borrows_objects() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var id = Fn.new {|node| node.id }");
    let vm = &mut script.vm;
    let id: Function = vm.variable("main", "id")?.to()?;
    assert_eq!(id.call(vm, (Node { id: 9 },))?.to::<u16>()?, 9);

    let counter: Handle = vm.variable("main", "a")?.to()?;
    counter.get(vm)?.to::<RefMut<'_, Counter>>()?.value = 5.0;
    let value = counter.get(vm)?;
    let first: Ref<'_, Counter> = value.to()?;
    assert!(value.to::<Ref<'_, Counter>>().is_ok());
    let error = value.to::<RefMut<'_, Counter>>().unwrap_err().to_string();
    assert_eq!(error, "Counter is already in use.");
    assert_eq!(first.value, 5.0);
    drop(first);
    assert_eq!(counter.invoke(vm, "value", ())?.to::<f64>()?, 5.0);
    Ok(())
}

#[test]
fn a_class_must_be_declared_before_rust_makes_objects() {
    let mut vm = WrenVm::new(|_| {});
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(error.contains("There is no module 'main'."), "{error}");
    vm.interpret("main", "").unwrap();
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(
        error.contains("There is no variable 'Node' in module 'main'."),
        "{error}"
    );
    vm.interpret("main", "class Node {}").unwrap();
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(
        error.contains("Node is not bound to a foreign class."),
        "{error}"
    );
}

#[test]
fn handles_keep_values_alive_until_they_are_dropped() -> Result<(), Error> {
    let mut script = Script::new();
    script.run("var calls = 0\nvar timer = Timer.new()");
    script.run("timer.start(Fn.new { calls = calls + 1 })\ntimer.keep(\"a\" + \"b\")");
    script.run("timer.keep([1])\nSystem.gc()\nfor (i in 1..1000) \"x\" * i");
    script.check(&[("timer.kept", "[ab, [1]]")]);

    let vm = &mut script.vm;
    let timer: Handle = vm.variable("main", "timer")?.to()?;
    let callback = timer.get(vm)?.to::<Ref<'_, Timer>>()?.callback.clone();
    for _ in 0..3 {
        callback.as_ref().unwrap().call(vm, ())?;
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
    // The other VM may be at the same address.
    let mut other = Script::new();
    let vm = &mut other.vm;
    let expected = "The handle belongs to another VM.";
    let errors = [
        handle.get(vm).unwrap_err(),
        handle.invoke(vm, "count", ()).unwrap_err(),
        function.call(vm, ()).unwrap_err(),
        vm.create(&handle).unwrap_err(),
        vm.create(vec![function.clone()]).unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.to_string(), expected);
    }
    drop((handle, function));
}

#[test]
fn values_of_two_vms_do_not_mix() -> Result<(), Error> {
    let (mut one, mut two) = (Script::new(), Script::new());
    let list = one.vm.create(vec!["a"])?;
    let echo: Handle = two.vm.create(Vec::<f64>::new())?;
    let value = list.get(&mut one.vm)?;
    assert!(echo.invoke(&mut two.vm, "add(_)", (value,)).is_err());
    assert!(echo.invoke(&mut two.vm, "add(_)", (&list,)).is_err());
    Ok(())
}

#[test]
fn slots_can_be_read_and_written_with_the_same_conversions() {
    let script = Script::new();
    let vm = &script.vm;
    vec![1u8, 2].to_slot(vm, 3).unwrap();
    assert_eq!(Vec::<u8>::from_slot(vm, 3).unwrap(), [1, 2]);
    assert!(vm.is_slot_null(0));
    let slot = TypedSlot::<(String, bool)>::new(vm, 1);
    slot.set((String::from("a"), true)).unwrap();
    assert_eq!(slot.get().unwrap(), (String::from("a"), true));
    let error = f64::from_slot(vm, 1).unwrap_err().to_string();
    assert_eq!(error, "The value in slot 1 must be a number.");
    assert!(f64::from_slot(vm, 100).is_err());
}

/// A conversion that keeps a reference to the VM and changes the slot that it
/// borrows from.
#[test]
fn a_conversion_can_not_use_the_vm() {
    thread_local!(static VM: RefCell<Option<Rc<WrenVm>>> = const { RefCell::new(None) });
    #[derive(Debug)]
    struct Evil;
    impl<'a> FromWren<'a> for Evil {
        const EXPECTED: &'static str = "a string";

        fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
            let text: &str = value.get().ok_or(Mismatch::Type)?;
            let vm = VM.take().unwrap();
            let changed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                vm.set_slot_string(0, "other");
            }));
            assert!(changed.is_err());
            assert_eq!(text, "text");
            Ok(Self)
        }
    }
    let vm = Rc::new(WrenVm::new(|_| {}));
    vm.set_slot_string(0, "text");
    VM.set(Some(vm.clone()));
    Evil::from_slot(&*vm, 0).unwrap();
    vm.set_slot_string(0, "possible again");
}

/// Such a number looks like an object to the C VM.
#[test]
fn a_nan_with_other_bits_is_still_a_nan() {
    let mut script = Script::new();
    for bits in [0xfffc_0000_0000_1000, 0x7ffc_0000_0000_0001, u64::MAX] {
        let nan = script.vm.create(f64::from_bits(bits)).unwrap();
        let value = nan.get(&mut script.vm).unwrap().to::<f64>();
        assert!(value.unwrap().is_nan());
    }
}

/// What a script prints that uses the class in the module `math`.
fn run_with_vector(source: &str) -> (String, WrenResult<()>) {
    let mut classes = ForeignClassRegistry::new();
    let mut methods = ForeignMethodRegistry::new();
    Vec2::register(&mut classes, &mut methods);
    let output = Rc::new(RefCell::new(String::new()));
    let out = output.clone();
    let mut vm = WrenVm::with_foreign(
        move |text| out.borrow_mut().push_str(text),
        None,
        Some(Box::new(|name| (name == "math").then(Vec2::to_wren))),
        methods,
        classes,
    );
    let result = vm.interpret("main", source);
    let output = output.take();
    (output, result)
}
