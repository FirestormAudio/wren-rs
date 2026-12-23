//! What scripts see of the classes in `classes.rs`, with any VM. `Script` is how the
//! tests of a VM run them.

use super::classes::Node;
use super::Script;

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
        ("Echo.several(1, 2, 3, 4, 5)", "[1, 2, 3, 4, 5]"),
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
fn an_object_is_free_again_after_errors() {
    Script::new().check(&[
        ("a.fail()", "failed"),
        ("a.add(a)", "Counter is already in use."),
        ("a.rename(1)", "Argument 1 must be a string."),
        ("a.rename(\"new\").name", "new"),
    ]);
}
