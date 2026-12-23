//! What foreign classes and calls from Rust do with the C VM.

#![forbid(unsafe_code)]

mod classes;

use std::cell::RefCell;
use std::rc::Rc;

use classes::{Counter, Echo, Node, Timer};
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
fn numbers_have_to_fit_the_parameter() {
    let whole = |range| format!("Argument 1 must be a whole number{range}.");
    let mut script = Script::new();
    for (name, min, max, range) in [
        ("u8", "0", "255", " from 0 to 255"),
        ("u16", "0", "65535", " from 0 to 65535"),
        ("u32", "0", "4294967295", " from 0 to 4294967295"),
        ("i8", "-128", "127", " from -128 to 127"),
        ("i16", "-32768", "32767", " from -32768 to 32767"),
        (
            "i32",
            "-2147483648",
            "2147483647",
            " from -2147483648 to 2147483647",
        ),
    ] {
        let eval = |script: &mut Script, x: &str| script.eval(&format!("Echo.{name}({x})"));
        assert_eq!(eval(&mut script, min), min);
        assert_eq!(eval(&mut script, max), max);
        for x in [
            &format!("{min} - 1"),
            &format!("{max} + 1"),
            "1.5",
            "0/0",
            "1/0",
            "\"1\"",
            "null",
        ] {
            assert_eq!(eval(&mut script, x), whole(range), "{name}({x})");
        }
    }
}

#[test]
fn large_integers_stop_at_the_power_of_two_after_the_largest() {
    let mut script = Script::new();
    for (name, too_large, fits, too_small) in [
        ("u64", "2.pow(64)", "2.pow(63)", "-1"),
        ("usize", "2.pow(64)", "2.pow(31)", "-1"),
        ("i64", "2.pow(63)", "-(2.pow(63))", "-(2.pow(64))"),
        ("isize", "2.pow(63)", "-(2.pow(31))", "-(2.pow(64))"),
    ] {
        let source = format!("Echo.{name}({fits}) == {fits}");
        assert_eq!(script.eval(&source), "true", "{source}");
        for x in [too_large, too_small, "0.5", "0/0"] {
            let error = script.eval(&format!("Echo.{name}({x})"));
            let expected = "Argument 1 must be a whole number";
            assert!(error.starts_with(expected), "{name}({x}): {error}");
        }
    }
}

#[test]
fn values_keep_their_meaning() {
    Script::new().check(&[
        ("Echo.f64(1.5)", "1.5"),
        ("Echo.f64(1/0)", "infinity"),
        ("Echo.f64(0/0)", "nan"),
        ("Echo.f64(true)", "Argument 1 must be a number."),
        ("Echo.f32(0.1) == 0.1", "false"),
        ("Echo.f32(\"\")", "Argument 1 must be a number."),
        ("Echo.bool(true)", "true"),
        ("Echo.bool(false)", "false"),
        ("Echo.bool(null)", "Argument 1 must be a bool."),
        ("Echo.string(\"añ\")", "añ"),
        ("Echo.string(\"\") == \"\"", "true"),
        ("Echo.string(1)", "Argument 1 must be a string."),
        ("Echo.text(\"añ\", \"b\")", "añ"),
        ("Echo.text(\"a\", 2)", "Argument 2 must be a string."),
        (
            "Echo.text(\"\\xff\", \"\")",
            "Argument 1 must be a string that is valid UTF-8.",
        ),
        ("Echo.bytes(\"a\\xff\\0b\") == \"a\\xff\\0b\"", "true"),
        ("Echo.bytes([1])", "Argument 1 must be a string."),
        ("Echo.length(\"a\\xff\\0b\")", "4"),
        ("Echo.option(null)", "null"),
        ("Echo.option(3)", "3"),
        (
            "Echo.option(300)",
            "Argument 1 must be a whole number from 0 to 255.",
        ),
        ("Echo.array()", "[1, 2, 3]"),
        ("Echo.nothing()", "null"),
        (
            "Echo.many(1, 2, 3, 4, 5, 6, 7, 8)",
            "[1, 2, 3, 4, 5, 6, 7, 8]",
        ),
    ]);
}

#[test]
fn lists_and_maps_are_converted_with_their_contents() {
    Script::new().check(&[
        ("Echo.list([])", "[]"),
        ("Echo.list([\"a\", null])", "[a, null]"),
        ("Echo.list({})", "Argument 1 must be a list."),
        (
            "Echo.list([\"a\", 1])",
            "Element 1 of argument 1 must be a string.",
        ),
        (
            "Echo.tuple([1.5, \"a\", [[true, 2]]])",
            "[1.5, a, [[true, 2]]]",
        ),
        (
            "Echo.tuple([1.5, \"a\"])",
            "Argument 1 must be a list of length 3.",
        ),
        (
            "Echo.tuple([1, \"a\", [[true, 1], [true, 256]]])",
            "Element 1 of element 1 of element 2 of argument 1 must be a whole number from 0 to 255.",
        ),
        ("Echo.elements([1, \"a\", [2]])", "[1, a, [2]]"),
        ("Echo.elements(1..2)", "Argument 1 must be a list."),
        ("Echo.count([])", "[0, true]"),
        ("Echo.count([1])", "[1, true]"),
        ("Echo.entry({\"a\": 1, 2: 3, \"b\": [4]}, \"b\")", "[4]"),
        ("Echo.entry({\"a\": 1}, \"b\")", "null"),
        ("Echo.entry([], \"b\")", "Argument 1 must be a map."),
        ("Echo.entries({})", "[0, true, []]"),
        ("Echo.entries({null: 1})", "[1, false, [[null, 1]]]"),
        ("Echo.map()[\"b\"]", "2"),
    ]);
}

#[test]
fn removed_entries_of_a_map_are_skipped() {
    let mut script = Script::new();
    let output = script.run(
        "var map = {}
for (i in 0...100) map[i] = i
for (i in 0...99) map.remove(i)
System.write(Echo.entries(map))",
    );
    assert_eq!(output, "[1, false, [[99, 99]]]");
}

#[test]
fn a_handle_is_the_value_itself() {
    Script::new().check(&[
        ("Echo.handle(a) == a", "true"),
        ("Echo.handle(null)", "null"),
        ("Echo.function(Fn.new {|x| x + 1 }).call(2)", "3"),
        ("Echo.function(a)", "Argument 1 must be a function."),
        ("Echo.function(Fn)", "Argument 1 must be a function."),
    ]);
}

#[test]
fn an_object_in_use_is_an_error() {
    let mut script = Script::new();
    script.check(&[
        ("a.takeFrom(a)", "Counter is already in use."),
        ("a.add(a)", "Counter is already in use."),
        ("a.chooseMut(a)", "Counter is already in use."),
        ("a.value", "1"),
        ("a.addCopy(a).value", "2"),
        ("a.takeFrom(b).value", "4"),
        ("b.value", "0"),
        ("b.add(a).value", "4"),
        ("b.chooseMut(a)", "b"),
        ("a.value", "5"),
    ]);
}

#[test]
fn an_object_can_be_shared_by_several_arguments() {
    Script::new().check(&[
        ("a.sum(a, a)", "3"),
        ("a.sum(b, null)", "3"),
        ("a.sum(1, null)", "Argument 1 must be a Counter."),
        ("a.sum(Counter, null)", "Argument 1 must be a Counter."),
        ("a.sum(a, Timer.new())", "Argument 2 must be a Counter."),
        ("a.add(Echo.new())", "Argument 1 must be a Counter."),
        (
            "Echo.option(a)",
            "Argument 1 must be a whole number from 0 to 255.",
        ),
    ]);
}

#[test]
fn an_object_is_free_again_after_errors_and_panics() {
    Script::new().check(&[
        ("a.fail()", "failed"),
        ("a.panic()", "foreign method panicked"),
        ("a.add(a)", "Counter is already in use."),
        ("a.rename(1)", "Argument 1 must be a string."),
        ("a.rename(\"new\").name", "new"),
    ]);
}

#[test]
fn a_method_checks_its_receiver() {
    let mut script = Script::new();
    script.run("{\nclass Counter {\nconstruct new() {}\nforeign name\nforeign value\n}\na = Counter.new()\n}");
    script.check(&[
        ("a.name", "The receiver must be a Counter."),
        ("a.value", "The receiver must be a Counter."),
    ]);
}

#[test]
fn results_can_borrow_from_the_receiver() {
    let mut script = Script::new();
    script.check(&[
        ("a.name", "a"),
        ("a.label", "a"),
        ("a.choose(true, a, \"x\", \"y\")", "a"),
        ("a.choose(false, b, \"x\", \"y\")", "null"),
        (
            "a.choose(true, b, 1, \"y\")",
            "Argument 3 must be a string.",
        ),
        (
            "a.choose(true, b, \"x\", 1)",
            "Argument 4 must be a string.",
        ),
        (
            "a.choose(true, 1, \"x\", 1)",
            "Argument 2 must be a Counter.",
        ),
        ("a.parts()[1].name", "a"),
    ]);
    // Nothing else refers to the object. Its strings are long enough for the
    // garbage collector to run in between.
    let output = script.run(
        "var words = (1..2000).map {|i| \"word%(i)\" }.join(\" \")
var ok = true
for (i in 1..20) {
  var made = Counter.new(1, words).words()
  ok = ok && made.count == 2000 && made[1999] == \"word2000\"
}
System.write(ok)",
    );
    assert_eq!(output, "true");
}

#[test]
fn constructors_can_fail() {
    Script::new().check(&[
        ("Counter.new(-1, \"\")", "-1 is negative"),
        ("Counter.new(1, 2)", "Argument 2 must be a string."),
        ("Counter.new(3, \"x\").value", "3"),
    ]);
}

#[test]
fn only_rust_creates_objects_without_constructor() {
    let mut script = Script::new();
    assert!(!Node::to_wren().contains("construct"));
    script.check(&[
        ("Node.make(7).id", "7"),
        ("Node.pair().map {|node| node.id }.toList", "[1, 2]"),
        ("Node.new()", "Node metaclass does not implement 'new()'."),
        ("Node.describe(Node.make(3))", "node 3"),
        ("Node.describe(1.5)", "constant 1.5"),
        ("Node.describe(a)", "Argument 1 must be a number or Node."),
    ]);
    // A script can declare the class with a constructor.
    script.run("{\nforeign class Node {\nconstruct new() {}\n}\na = Node\n}");
    script.check(&[("a.new()", "Node has no constructor.")]);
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
        ("yield", "Foreign error: the function yielded"),
        ("two", "Function expects more arguments."),
        ("a", "Foreign error: The value must be a function."),
        ("missing", "Foreign error: there is no variable 'missing'"),
    ] {
        let error = call(name).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{name}: {error}");
    }

    let list = vm.create(Vec::<f64>::new()).unwrap();
    for (signature, expected) in [
        ("add(_,_)", "add(_,_) has 2 parameters, not 1"),
        ("foo(_)", "List does not implement 'foo(_)'."),
        ("a\0(_)", "\"a\\0(_)\" is not the signature of a method"),
    ] {
        let error = list.invoke(vm, signature, (1,)).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
    }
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
    assert_eq!(error, "Foreign error: Counter is already in use.");
    assert_eq!(first.value, 5.0);
    drop(first);
    assert_eq!(counter.invoke(vm, "value", ())?.to::<f64>()?, 5.0);
    Ok(())
}

#[test]
fn a_class_must_be_declared_before_rust_makes_objects() {
    let mut vm = WrenVm::new(|_| {});
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(error.contains("there is no module 'main'"), "{error}");
    vm.interpret("main", "").unwrap();
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(error.contains("no variable 'Node' in 'main'"), "{error}");
    vm.interpret("main", "class Node {}").unwrap();
    let error = vm.create(Node { id: 1 }).unwrap_err().to_string();
    assert!(error.contains("not bound to a foreign class"), "{error}");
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
    let expected = "Foreign error: The handle belongs to another VM.";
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
    assert_eq!(
        error,
        "Foreign error: The value in slot 1 must be a number."
    );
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
