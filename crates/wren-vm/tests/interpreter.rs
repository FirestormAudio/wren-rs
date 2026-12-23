//! Running scripts. Each runs normally and with as many garbage collections as
//! possible, and both must do the same.

use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;

use wren_vm::{Config, Error, RuntimeError, Vm};

/// What a VM printed.
type Output = Rc<RefCell<Vec<u8>>>;

fn configs() -> [Config; 2] {
    let always_collect = Config {
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..Config::default()
    };
    [Config::default(), always_collect]
}

fn vm(config: Config) -> (Vm, Output) {
    let output = Output::default();
    let writer = output.clone();
    let write = Box::new(move |text: &[u8]| writer.borrow_mut().extend_from_slice(text));
    (Vm::new(Config { write, ..config }), output)
}

fn take(output: &Output) -> String {
    String::from_utf8(output.take()).unwrap()
}

/// What the script prints, which must run without errors. The lines are separated
/// by spaces.
fn run(source: &str) -> String {
    let [normal, collecting] = configs().map(|config| {
        let (mut vm, output) = vm(config);
        if let Err(error) = vm.interpret("main", source) {
            panic!("{error}");
        }
        take(&output).trim_end().replace('\n', " ")
    });
    assert_eq!(normal, collecting);
    normal
}

/// The error of a script.
fn fail(source: &str) -> RuntimeError {
    fail_with(source, configs())
}

fn fail_with(source: &str, configs: [Config; 2]) -> RuntimeError {
    let [normal, collecting] = configs.map(|config| {
        let (mut vm, output) = vm(config);
        let Err(Error::Runtime(error)) = vm.interpret("main", source) else {
            panic!("it should fail");
        };
        // The VM still works.
        vm.interpret("main", "System.print(1 + 2)").unwrap();
        assert!(take(&output).ends_with("3\n"));
        error
    });
    assert_eq!(normal.to_string(), collecting.to_string());
    normal
}

#[test]
fn operands_are_evaluated_from_left_to_right() {
    let source = "
        var f = Fn.new {|a, b|
          System.print(a + (a = 5))
          System.print([a, a = 2, a, b, b = a, b].toString)
          var c = a
          a = 7
          System.print(c + a)
          System.print(a - (a = a - 1) * a)
        }
        f.call(1, 3)";
    assert_eq!(run(source), "6 [5, 2, 2, 3, 2, 2] 9 -29");
}

#[test]
fn a_closure_changes_a_variable_during_an_expression() {
    let source = "
        var f = Fn.new {|a|
          var change = Fn.new { a = a * 10 }
          System.print(a + change.call() + a)
          var b = a
          change.call()
          System.print(b)
          System.print(a)
        }
        f.call(1)";
    assert_eq!(run(source), "21 10 100");
}

#[test]
fn closures_share_variables() {
    let source = "
        var get
        var set
        {
          var hidden = 0
          var value = 1
          get = Fn.new { value }
          set = Fn.new {|to| value = to }
          set.call(2)
          System.print(value)
        }
        System.print(get.call())
        set.call([3])
        System.print(get.call())";
    assert_eq!(run(source), "2 2 [3]");
}

#[test]
fn each_iteration_has_its_own_variables() {
    let source = "
        var fns = []
        for (i in 1..5) {
          var j = i * 10
          fns.add(Fn.new { i + j })
          if (i == 2) continue
          j = j + 100
          if (i == 4) break
        }
        System.print(fns.map {|f| f.call() }.toList)";
    assert_eq!(run(source), "[111, 22, 133, 144]");
}

#[test]
fn upvalues_reach_through_several_functions() {
    let source = "
        var counter = Fn.new {|start|
          return Fn.new {
            return Fn.new { start = start + 1 }
          }
        }
        var a = counter.call(1)
        var b = counter.call(10)
        a.call().call()
        b.call().call()
        System.print(a.call().call())
        System.print(b.call().call())";
    assert_eq!(run(source), "3 12");
}

#[test]
fn operators_call_methods() {
    let source = "
        class Op {
          construct new(name) { _name = name }
          name { _name }
          +(other) { \"%(_name)+%(other)\" }
          -(other) { \"%(_name)-%(other)\" }
          *(other) { \"%(_name)*%(other)\" }
          /(other) { \"%(_name)/%(other)\" }
          %(other) { \"%(_name)rem%(other)\" }
          <(other) { other == 1 }
          >(other) { other == 1 }
          <=(other) { other == 1 }
          >=(other) { other == 1 }
          ==(other) { other == 1 }
          !=(other) { other == 1 }
          ! { \"not\" }
          - { \"negative\" }
          [index] { \"at%(index)\" }
          [index]=(value) { \"%(index)=%(value)\" }
        }
        var f = Fn.new {|a, b|
          System.print([a + b, a - b, a * b, a / b, a % b, !a, -a, a[b], a[b] = 3])
          System.print([a + 2, a - 2, a * 2, a / 2, a % 2, a[2], a[2] = 3])
          System.print([a < b, a > b, a <= b, a >= b, a == b, a != b])
          System.print([a < 2, a > 2, a <= 2, a >= 2, a == 2, a != 2])
          var yes = []
          if (a < b) yes.add(1)
          if (a > b) yes.add(2)
          if (a <= b) yes.add(3)
          if (a >= b) yes.add(4)
          if (a == b) yes.add(5)
          if (a != b) yes.add(6)
          if (a < 2 || a > 2 || a <= 2 || a >= 2 || a == 2 || a != 2) yes.add(7)
          System.print(yes)
          a = a + b
          System.print(a)
          a = Op.new(\"y\")
          a = a * 2
          System.print(a)
        }
        f.call(Op.new(\"x\"), 1)";
    let expected = "\
        [x+1, x-1, x*1, x/1, xrem1, not, negative, at1, 1=3] \
        [x+2, x-2, x*2, x/2, xrem2, at2, 2=3] \
        [true, true, true, true, true, true] \
        [false, false, false, false, false, false] \
        [1, 2, 3, 4, 5, 6] x+1 y*2";
    assert_eq!(run(source), expected);
}

#[test]
fn comparisons_with_nan_are_false() {
    let source = "
        var nan = 0 / 0
        System.print([nan < 1, nan > 1, nan <= nan, nan >= nan, nan == nan, nan != nan])
        if (nan == nan) System.print(\"wrong\")
        if (nan != nan) System.print(\"right\")
        if (!(nan < 1)) System.print(\"right\")
        System.print([0 == -0, 1 == null, null == null, null != 1, \"a\" == \"a\", (1..2) == (1..2)])
        System.print([-7 % 4, 7 % -4, -0 % 3, 7.5 % 2, 5 % 0])";
    let expected = "[false, false, false, false, false, true] right right \
        [true, false, true, true, true, true] [-3, 3, -0, 1.5, nan]";
    assert_eq!(run(source), expected);
}

#[test]
fn conditions_can_be_any_value() {
    let source = "
        var f = Fn.new {|a, b| [a && b, a || b, !a, a ? 1 : 2] }
        System.print(f.call(null, 0))
        System.print(f.call(0, false))
        System.print(f.call(false, null))
        if (null) System.print(1) else System.print(2)
        while (true) break
        while (false) System.print(3)
        System.print((1 < 2 && 2 < 1) ? 4 : 5)";
    assert_eq!(
        run(source),
        "[null, 0, true, 2] [false, 0, false, 1] [false, null, true, 2] 2 5"
    );
}

#[test]
fn loops_iterate_over_everything() {
    let source = "
        class Countdown {
          construct new(from) { _from = from }
          iterate(i) { i == null ? _from : (i > 1 ? i - 1 : false) }
          iteratorValue(i) { [i] }
        }
        var all = []
        var add = Fn.new {|sequence|
          for (x in sequence) all.add(x)
          all.add(\"-\")
        }
        add.call(1..3)
        add.call(3...1)
        add.call(1...1)
        add.call(1..1)
        add.call([])
        add.call([null, false])
        add.call(\"hé\")
        add.call(Countdown.new(2))
        System.print(all)";
    assert_eq!(
        run(source),
        "[1, 2, 3, -, 3, 2, -, -, 1, -, -, null, false, -, h, é, -, [2], [1], -]"
    );
}

#[test]
fn a_list_can_grow_and_shrink_while_iterating() {
    let source = "
        var list = [1, 2, 3]
        for (x in list) {
          if (x < 3) list.add(x + 10)
          if (x == 11) list.removeAt(0)
        }
        System.print(list)";
    assert_eq!(run(source), "[2, 3, 11, 12]");
    let source = "var list = [1, 2]\nfor (x in list) {\n  list.clear()\n}\nSystem.print(list)";
    assert_eq!(run(source), "[]");
}

#[test]
fn subclasses_have_the_fields_and_methods_of_their_superclass() {
    let source = "
        class A {
          construct new(a) { _a = a }
          a { _a }
          a=(value) { _a = value }
          who { \"A\" }
          name { who }
        }
        class B is A {
          construct new(a, b) {
            super(a)
            _b = b
          }
          b { _b }
          who { \"B\" + super.who }
          both { Fn.new { [a, _b, super.name] } }
        }
        class C is B {
          construct new() {
            super(1, 2)
            _c = 3
          }
          c { _c }
          who { \"C\" + super.who }
        }
        var c = C.new()
        c.a = 4
        System.print([c.a, c.b, c.c, c.name, c.both.call(), c is A])";
    assert_eq!(run(source), "[4, 2, 3, CBA, [4, 2, CBA], true]");
}

#[test]
fn a_class_definition_can_run_with_different_superclasses() {
    let source = "
        class None {}
        class One {
          construct new() { _x = 1 }
          sum { _x }
        }
        class Two {
          construct new() {
            _x = 1
            _y = 2
          }
          sum { _x + _y }
        }
        var define = Fn.new {|base|
          class Derived is base {
            construct new() {
              super()
              _z = 10
            }
            sum { Fn.new { super.sum + _z }.call() }
          }
          return Derived
        }
        var classes = [One, Two, One, Two].map(define).toList
        System.print(classes.map {|class_| class_.new().sum }.toList)";
    assert_eq!(run(source), "[11, 13, 11, 13]");
}

#[test]
fn a_superclass_can_be_garbage_before_the_next_one_is_defined() {
    let source = "
        var small = Fn.new {
          class Small {
            construct new() { _a = 1 }
          }
          return Small
        }
        var large = Fn.new {
          class Large {
            construct new() {
              _a = 1
              _b = 2
            }
            b { _b }
          }
          return Large
        }
        var derive = Fn.new {|base|
          class Derived is base {
            construct new() { _c = 3 }
            c { [_c] }
          }
          return Derived.new()
        }
        for (i in 1..3) {
          System.print(derive.call(small.call()).c)
          var object = derive.call(large.call())
          System.print([object.b, object.c])
        }";
    assert_eq!(
        run(source),
        "[3] [null, [3]] [3] [null, [3]] [3] [null, [3]]"
    );
}

#[test]
fn a_class_inside_of_a_method_has_its_own_superclass() {
    let source = "
        class Base {
          construct new() { _base = \"base\" }
          name { \"Base\" }
        }
        class Outer is Base {
          construct new() {
            super()
            _outer = \"outer\"
          }
          inner {
            class Inner {
              construct new() { _inner = \"inner\" }
              all { [_inner, super.toString] }
            }
            return Inner.new().all
          }
          all { [_outer, super.name] }
        }
        System.print([Outer.new().inner, Outer.new().all, Outer.new().inner])";
    assert_eq!(
        run(source),
        "[[inner, instance of Inner], [outer, Base], [inner, instance of Inner]]"
    );
}

#[test]
fn static_fields_belong_to_the_class() {
    let source = "
        class A {
          static next { __count = (__count || 0) + 1 }
          count { __count }
          construct new() {}
        }
        A.next
        A.next
        System.print(A.new().count)";
    assert_eq!(run(source), "2");
}

#[test]
fn functions_ignore_extra_arguments() {
    let source = "
        var f = Fn.new {|a|
          var b = 5
          return [a, b]
        }
        System.print(f.call(1, 2, 3))
        System.print(Fn.new { 4 }.call(1))";
    assert_eq!(run(source), "[1, 5] 4");
    assert_eq!(
        fail("Fn.new {|a, b| a }.call(1)").message,
        "Function expects more arguments."
    );
}

#[test]
fn functions_can_use_more_slots_than_instructions_can_address() {
    let mut source = String::from("var f = Fn.new {|p|\n");
    for number in 0..247 {
        writeln!(source, "var v{number} = p + {number}").unwrap();
    }
    source.push_str(
        "
        var get = Fn.new { v246 }
        class A {
          construct new(x) { _x = x }
          x { _x }
          +(other) { _x + other.x }
        }
        class B is A {
          construct new(x) { super(x) }
          twice { [super.x, x] }
        }
        v246 = v246 + 1
        System.print([v0, v246, get.call(), A.new(v1) + A.new(v2), B.new(v3).twice, -v4, v5 < v6])
        System.print([[[[v0 + v246 * v245 - v1, v244 == 245 ? \"yes\" : \"no\", [v243, \"text\", null][1]]]]])
        for (i in [v1, v2]) System.print(Fn.new { i = i * i }.call())
        var i = 0
        while (i < v2) i = i + 1
        System.print(i)
        v245 = i
        System.print(v245 + 1)
        return v246\n}\nSystem.print(f.call(1))",
    );
    assert_eq!(
        run(&source),
        "[1, 248, 248, 5, [4, 4], -5, true] [[[[61007, yes, text]]]] 4 9 3 4 248"
    );
}

#[test]
fn superclasses_are_checked() {
    let message = |source: &str| fail(source).message;
    assert_eq!(
        message("class A is 1 {}"),
        "Class 'A' cannot inherit from a non-class object."
    );
    for class in [
        "Class", "Fiber", "Fn", "List", "Map", "Range", "String", "Bool", "Null", "Num",
    ] {
        assert_eq!(
            message(&format!("class A is {class} {{}}")),
            format!("Class 'A' cannot inherit from built-in class '{class}'.")
        );
    }
    let class = |name: &str, superclass: &str, fields: usize| {
        let mut class =
            format!("class {name} is {superclass} {{\nconstruct new() {{}}\nfill() {{\n");
        for field in 0..fields {
            writeln!(class, "_{name}{field} = {field}").unwrap();
        }
        writeln!(class, "return _{name}0 + _{name}{}\n}}\n}}", fields - 1).unwrap();
        class
    };
    let source = class("A", "Object", 200) + &class("B", "A", 55);
    assert_eq!(run(&(source + "System.print(B.new().fill())")), "54");
    let source = class("A", "Object", 200) + &class("B", "A", 56);
    assert_eq!(
        message(&source),
        "Class 'B' may not have more than 255 fields, including inherited ones."
    );
}

#[test]
fn missing_methods_are_errors() {
    let message = |source: &str| fail(source).message;
    assert_eq!(message("null.foo"), "Null does not implement 'foo'.");
    assert_eq!(message("1.foo(2)"), "Num does not implement 'foo(_)'.");
    assert_eq!(message("null + 1"), "Null does not implement '+(_)'.");
    assert_eq!(
        message("class A {}\nA.foo"),
        "A metaclass does not implement 'foo'."
    );
    assert_eq!(
        message(
            "class A {}\nclass B is A {\nconstruct new() {}\nfoo { super.foo }\n}\nB.new().foo"
        ),
        "A does not implement 'foo'."
    );
    assert_eq!(message("1 + null"), "Right operand must be a number.");
    assert_eq!(
        message("if (1 < null) 1"),
        "Right operand must be a number."
    );
}

#[test]
fn errors_have_a_stack_trace_without_built_in_methods() {
    let source = "class A {
  static run(list) {
    list.each {|x|
      x.oops(
        1)
    }
  }
}

if (1 < 2) {
  A.run([1])
}";
    let error = fail(source);
    let trace = error.trace.iter();
    let trace: Vec<_> = trace
        .map(|frame| (&frame.module[..], frame.line, &frame.function[..]))
        .collect();
    assert_eq!(error.message, "Num does not implement 'oops(_)'.");
    assert_eq!(
        trace,
        [
            ("main", 5, "<block>"),
            ("main", 6, "run(_)"),
            ("main", 11, "(script)")
        ]
    );
}

#[test]
fn modules_keep_their_variables() {
    for config in configs() {
        let (mut vm, output) = vm(config);
        vm.interpret("a", "var x = [1]\nvar f = Fn.new { x }")
            .unwrap();
        vm.interpret("b", "var x = 2").unwrap();
        vm.interpret("a", "x.add(3)\nSystem.print(f.call())")
            .unwrap();
        vm.interpret("b", "System.print(x)").unwrap();
        assert_eq!(take(&output), "[1, 3]\n2\n");
        assert!(matches!(
            vm.interpret("a", "var x = 1"),
            Err(Error::Compile(_))
        ));
        assert!(matches!(
            vm.interpret("a", "System.print(y)"),
            Err(Error::Compile(_))
        ));
        assert_eq!(take(&output), "");
    }
}

#[test]
fn closures_keep_their_variables_after_an_error() {
    for config in configs() {
        let (mut vm, output) = vm(config);
        let source = "
            var f
            {
              var x = [1, 2]
              f = Fn.new { x }
              null.oops
            }";
        vm.interpret("main", source).unwrap_err();
        let source = "for (i in 1..3) System.print([i])\nSystem.print(f.call())";
        vm.interpret("main", source).unwrap();
        assert_eq!(take(&output), "[1]\n[2]\n[3]\n[1, 2]\n");
    }
}

#[test]
fn endless_recursion_is_an_error() {
    let configs = configs().map(|config| Config {
        max_call_depth: 100,
        ..config
    });
    let source = "class A {\nstatic run(n) { n == 0 ? 0 : 1 + run(n - 1) }\n}
        System.print(A.run(99))\nA.run(100)";
    let error = fail_with(source, configs);
    assert_eq!(error.message, "Stack overflow.");
    assert_eq!(error.trace.len(), 101);
}

#[test]
fn using_too_much_memory_is_an_error() {
    let configs = configs().map(|config| Config {
        max_heap_size: 1 << 18,
        ..config
    });
    let source = "
        var garbage = 0
        for (i in 1..3000) garbage = [i, i, i, i, i]
        System.print(garbage)
        {
          var list = null
          while (true) list = [list]
        }";
    let error = fail_with(source, configs);
    assert_eq!(error.message, "Out of memory.");
    assert_eq!(error.trace[0].line, 7);
}

#[test]
fn garbage_is_collected() {
    let source = "
        class Node {
          construct new(next) { _next = next }
          next { _next }
        }
        var kept = null
        for (i in 1..100) {
          var chain = null
          for (j in 1..40) chain = Node.new(chain)
          if (i % 25 == 0) kept = Node.new(kept)
        }
        var count = 0
        while (kept) {
          count = count + 1
          kept = kept.next
        }
        System.print(count)";
    assert_eq!(run(source), "4");
    // It only fits because the garbage is freed.
    let (mut vm, output) = vm(Config {
        max_heap_size: 300_000,
        ..Config::default()
    });
    vm.interpret("main", source).unwrap();
    assert_eq!(take(&output), "4\n");
}

/// Upstream prints the same.
#[test]
fn maps_have_the_order_of_upstream() {
    let source = "
        var map = {}
        for (key in [0, -0, 1, 2.5, -1, 1e300, 1/0, 4294967296, null, true, false,
            \"\", \"a\", \"é\", \"text\", 1..2, 1...2, 0.5..-3, Num, String, Num.type]) {
          map[key] = map.count
        }
        System.print(map)
        for (key in [0, null, \"a\", 1..2, Num]) map.remove(key)
        for (i in 1..13) map[i] = i
        for (i in 1..13) map.remove(i)
        System.print(map.keys.toList)";
    assert_eq!(
        run(source),
        "{infinity: 6, false: 10, é: 13, : 11, 2.5: 3, 0: 0, null: 8, true: 9, a: 12, \
         Num metaclass: 20, 4294967296: 7, Num: 18, -0: 1, 1: 2, 1e+300: 5, 1..2: 15, \
         1...2: 16, 0.5..-3: 17, String: 19, -1: 4, text: 14} \
         [infinity, false, é, , text, 2.5, Num metaclass, true, 4294967296, -0, 1e+300, String, \
         1...2, 0.5..-3, -1]"
    );
}

/// Upstream's hash of other characters depends on whether `char` is signed.
#[test]
#[cfg(target_arch = "x86_64")]
fn keys_that_are_not_ascii_have_the_order_of_upstream() {
    let source = "
        var map = {}
        for (i in 1..200) map[i] = i
        for (text in [\"é\", \"ü\", \"€\", \"日本\", \"\\xff\"]) map[text] = 0
        var keys = map.keys.toList
        System.print(keys.where {|key| key is String }.map {|key| key.bytes[0] }.toList)
        System.print((1..200).where {|i| keys[i] is String }.toList)";
    assert_eq!(
        run(source),
        "[226, 195, 230, 195, 255] [18, 28, 31, 80, 133]"
    );
}

/// They are equal but have different hashes. Upstream may lose one of them when a
/// map grows, and doesn't notice.
#[test]
fn ranges_from_zero_and_minus_zero_are_unreliable_keys() {
    let source = "
        var map = {}
        map[0..61] = 1
        map[-0..61] = 2
        System.print([map.keys.count, map.count])
        for (i in 0...20) map[i] = i
        System.print([map.keys.count, map.count])";
    assert_eq!(run(source), "[2, 2] [21, 22]");
}

#[test]
fn a_map_can_change_during_iteration() {
    let source = "
        var map = {1: 1, 2: 2, 3: 3, 4: 4, 5: 5}
        var seen = []
        for (entry in map) {
          seen.add(entry.key)
          map.remove(entry.key)
          if (seen.count < 6) map[entry.key + 10] = 1
        }
        System.print(seen)
        System.print(map)
        for (key in map.keys) map.clear()
        System.print(map)";
    assert_eq!(
        run(source),
        "[2, 1, 3, 5, 12, 4, 15] {13: 1, 22: 1, 11: 1} {}"
    );
    let source = "
        var map = {1: 1, 2: 2, 3: 3}
        var iterator = map.iterate(null)
        map.remove(map.keys.iteratorValue(iterator))
        map.iteratorValue(iterator)";
    assert_eq!(fail(source).message, "Invalid map iterator.");
    let source = "
        var map = {1: 1}
        var iterator = map.iterate(null)
        map.clear()
        map.iteratorValue(iterator)";
    assert_eq!(fail(source).message, "Iterator out of bounds.");
}

#[test]
fn maps_keep_their_keys_and_values_alive() {
    let source = "
        var map = {}
        for (i in 1..200) {
          map[\"key %(i)\"] = [i]
          map[i..i] = \"value %(i)\"
          if (i > 20) map.remove(\"key %(i - 20)\")
        }
        map[\"map\"] = map
        var sum = 0
        for (i in 1..200) {
          if (map.containsKey(\"key %(i)\")) sum = sum + map[\"key %(i)\"][0]
          if (map[\"map\"][i..i] != \"value %(i)\") System.print(i)
        }
        System.print([map.count, sum])";
    assert_eq!(run(source), "[221, 3810]");
}

#[test]
fn a_map_that_does_not_fit_is_an_error() {
    let configs = configs().map(|config| Config {
        max_heap_size: 1 << 18,
        ..config
    });
    let source = "
        {
          var map = {}
          for (i in 1..100000) map[i] = i
        }";
    let error = fail_with(source, configs);
    assert_eq!(error.message, "Out of memory.");
    assert_eq!(error.trace[0].line, 4);
}

#[test]
fn classes_have_their_runtime_attributes() {
    let source = "
        #!a
        #!b = 1
        #!c(d = \"e\", d, f = false)
        #hidden
        class A {
          #!m
          foo(x) {}
          #!g(z = 1)
          static bar { 1 }
        }
        System.print(A.attributes.type)
        System.print(A.attributes)
        class B {
          #!m
          foo {}
        }
        System.print(B.attributes)
        #hidden
        class C {}
        System.print(C.attributes)";
    assert_eq!(
        run(source),
        "ClassAttributes \
         attributes:{c: {d: [e, null], f: [false]}, null: {b: [1], a: [null]}} \
         methods:{foo(_): {null: {m: [null]}}, static bar: {g: {z: [1]}}} \
         attributes:null methods:{foo: {null: {m: [null]}}} \
         null"
    );
}

#[test]
fn instances_of_metaclasses_are_not_classes() {
    for getter in ["name", "supertype", "toString", "attributes"] {
        let source = format!(
            "var T = Num.type
            class Foo is T {{
              construct new() {{}}
            }}
            Foo.new().{getter}"
        );
        assert_eq!(fail(&source).message, "Receiver must be a class.");
    }
    assert_eq!(
        run("var T = List.type\nclass A is T {}\nSystem.print(A.name)"),
        "A"
    );
}

#[test]
fn code_nests_up_to_the_limit() {
    let nested = |depth| format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    for (max_code_nesting, accepted, rejected) in [(500, 60, 90), (1000, 130, 160)] {
        let run = |source: &str| {
            let config = Config {
                max_code_nesting,
                ..Config::default()
            };
            vm(config).0.interpret("main", source)
        };
        assert!(run(&nested(accepted)).is_ok());
        assert!(matches!(run(&nested(rejected)), Err(Error::Compile(_))));
    }
}

#[cfg(feature = "random")]
#[test]
fn built_in_code_is_not_limited() {
    let config = Config {
        max_code_nesting: 30,
        ..Config::default()
    };
    let source = "import \"random\" for Random\nRandom.new(1).float()";
    assert!(vm(config).0.interpret("main", source).is_ok());
}
