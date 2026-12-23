//! Fibers. Each script runs normally and with as many garbage collections as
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

/// What was printed since the last time. The lines are separated by spaces.
fn take(output: &Output) -> String {
    let text = String::from_utf8(output.take()).unwrap();
    text.trim_end().replace('\n', " ")
}

fn runtime_error(result: Result<(), Error>) -> RuntimeError {
    match result {
        Err(Error::Runtime(error)) => error,
        Err(error) => panic!("{error}"),
        Ok(()) => panic!("it should fail"),
    }
}

/// Run scripts one after the other. Returns what each printed, and its error.
fn run_all<const N: usize>(sources: [&str; N]) -> [String; N] {
    let [normal, collecting] = configs().map(|config| {
        let (mut vm, output) = vm(config);
        sources.map(|source| match vm.interpret("main", source) {
            Ok(()) => take(&output),
            result => format!("{} !{}", take(&output), runtime_error(result).message),
        })
    });
    assert_eq!(normal, collecting);
    normal
}

fn run(source: &str) -> String {
    let [output] = run_all([source]);
    output
}

#[test]
fn values_go_in_both_directions() {
    let source = "
        var f = Fiber.new {|a|
          System.print(a)
          System.print(Fiber.yield(1))
          System.print(Fiber.yield())
          return 2
        }
        System.print(f.call(\"start\"))
        System.print(f.call(\"middle\"))
        System.print(f.call())
        System.print(f.isDone)
        f.call()";
    assert_eq!(
        run(source),
        "start 1 middle null null 2 true !Cannot call a finished fiber."
    );
}

#[test]
fn a_fiber_that_was_called_while_finished_has_a_caller() {
    let source = "
        var f = Fiber.new {}
        f.call()
        System.print(Fiber.new { f.call() }.try())
        System.print(Fiber.new { f.call() }.try())
        System.print(Fiber.new { f.transfer() }.try())";
    assert_eq!(
        run(source),
        "Cannot call a finished fiber. Fiber has already been called. \
         Cannot transfer to a finished fiber."
    );
}

#[test]
fn an_error_aborts_the_callers_up_to_a_try() {
    let source = "
        var inner = Fiber.new { [1].oops }
        var middle = Fiber.new { inner.call() }
        var outer = Fiber.new {
          System.print(middle.try())
          return \"outer goes on\"
        }
        System.print(outer.call())
        System.print([inner, middle, outer].map {|f| f.error }.toList)
        System.print([inner, middle, outer].map {|f| f.isDone }.toList)
        System.print(Fiber.new { inner.call() }.try())
        System.print(Fiber.new { middle.try() }.try())";
    let error = "List does not implement 'oops'.";
    assert_eq!(
        run(source),
        format!(
            "{error} outer goes on [{error}, {error}, null] [true, true, true] \
             Cannot call an aborted fiber. Cannot try an aborted fiber."
        )
    );
}

#[test]
fn a_try_can_yield_before_it_fails() {
    let source = "
        var f = Fiber.new {
          Fiber.yield(1)
          Fiber.abort([2])
        }
        System.print(f.try())
        System.print(f.try())
        System.print(f.error)
        var g = Fiber.new {
          Fiber.yield(3)
          Fiber.abort(4)
        }
        System.print(g.try())
        System.print(g.call())";
    assert_eq!(run(source), "1 [2] [2] 3 ![error object]");
}

#[test]
fn an_uncaught_error_has_the_trace_of_the_fiber_it_is_in() {
    let source = "class A {
  static fail() {
    null.oops
  }
}
var f = Fiber.new {
  A.fail()
}
var g = Fiber.new { f.call() }
g.call()";
    for config in configs() {
        let error = runtime_error(vm(config).0.interpret("main", source));
        assert_eq!(
            error.to_string(),
            "Null does not implement 'oops'.\n[main line 3] in fail()\n[main line 7] in <block>"
        );
    }
}

#[test]
fn an_error_can_be_transferred() {
    let source = "
        var main = Fiber.current
        var f = Fiber.new {
          main.transfer(\"waiting\")
          System.print(\"not reached\")
        }
        System.print(f.try())
        var g = Fiber.new { f.transferError(\"stop\") }
        System.print(g.try())
        System.print([f.error, g.error, g.isDone])
        System.print(Fiber.new { f.transferError(\"again\") }.try())";
    // The error continues where `f` was tried.
    assert_eq!(run(source), "waiting stop [stop, null, false] again");
    for config in configs() {
        let source = "\nvar f = Fiber.new {\n  System.print(1)\n}\nf.transferError(\"early\")";
        let error = runtime_error(vm(config).0.interpret("main", source));
        assert_eq!(error.to_string(), "early\n[main line 3] in <block>");
    }
}

#[test]
fn transferring_no_error_only_transfers() {
    let source = "
        var f = Fiber.new {|a| System.print([a, Fiber.current.error]) }
        var h = Fiber.new {}
        var g = Fiber.new {
          System.print(h.transferError(null))
          f.transferError(null)
        }
        h.call()
        g.call()";
    assert_eq!(run(source), "null [null, null]");
}

#[test]
fn variables_are_shared_with_suspended_fibers() {
    let source = "
        var get
        var set
        var f = Fiber.new {
          var a = [1]
          {
            var b = 2
            get = Fn.new { [a, b] }
            set = Fn.new {|x|
              b = x
              a = [a[0], x]
            }
            Fiber.yield(get.call())
            System.print([a, b])
            b = 5
            Fiber.yield()
          }
          a = 6
        }
        System.print(f.call())
        set.call(3)
        System.print(get.call())
        f.call()
        System.print(get.call())
        f.call()
        System.print(get.call())
        set = null
        f = null
        System.gc()
        System.print(get.call())";
    let [first, second] = run_all([source, "System.gc()\nSystem.print(get.call())"]);
    assert_eq!(
        first,
        "[[1], 2] [[1, 3], 3] [[1, 3], 3] [[1, 3], 5] [6, 5] [6, 5]"
    );
    assert_eq!(second, "[6, 5]");
}

#[test]
fn variables_outlive_a_suspended_fiber() {
    let source = "
        var get
        var set
        Fiber.new {
          var text = [1, 2]
          get = Fn.new { text }
          set = Fn.new {|x| text = x }
          Fiber.yield()
        }.call()
        for (i in 1..3) [i]
        System.gc()
        System.print(get.call())
        set.call([3])
        System.gc()
        System.print(get.call())";
    assert_eq!(run(source), "[1, 2] [3]");
}

#[test]
fn variables_outlive_aborted_fibers() {
    let source = "
        var gets = []
        var inner = Fiber.new {
          var a = [1]
          gets.add(Fn.new { a })
          null.oops
        }
        var outer = Fiber.new {
          var b = [2]
          gets.add(Fn.new { b })
          inner.call()
        }
        outer.try()
        System.gc()
        for (i in 1..3) [i]
        System.print(gets.map {|get| get.call() }.toList)";
    assert_eq!(run(source), "[[2], [1]]");
}

#[test]
fn closures_over_loop_variables_are_separate() {
    let source = "
        var fns = []
        var f = Fiber.new {
          for (i in 1..3) {
            var j = i * 10
            fns.add(Fn.new { j = j + i })
            Fiber.yield(i)
            j = j + 100
          }
        }
        while (!f.isDone) {
          f.call()
          System.print(fns.map {|fn| fn.call() }.toList)
        }";
    assert_eq!(run(source), "[11] [112, 22] [113, 124, 33] [114, 126, 136]");
}

#[test]
fn fibers_of_any_size_keep_their_variables() {
    for (count, depth) in [(3, 0), (30, 0), (60, 1), (100, 0), (240, 0), (5, 100)] {
        let mut source = String::from("var walk\nwalk = Fn.new {|depth, start|\n");
        for number in 0..count {
            writeln!(source, "var v{number} = [start + {number}]").unwrap();
        }
        write!(
            source,
            "var get = Fn.new {{ v{last}[0] }}
            var got = depth == 0 ? Fiber.yield(get) : walk.call(depth - 1, start)
            v0.add(got)
            return [v0, v{last}[0], get.call()].join(\" \")
            }}
            var fibers = (0..3).map {{|i|
              return Fiber.new {{ walk.call({depth}, i * 1000) }}
            }}.toList
            System.print(fibers.map {{|f| f.call().call() }}.toList)
            for (i in 0..3) {{
              var text = fibers[i].call(i)
              if (text.count < 50) System.print(text)
              if (text.count >= 50) System.print(text[-10..-1])
            }}",
            last = count - 1
        )
        .unwrap();
        let output = run(&source);
        let last = count - 1;
        assert!(
            output.starts_with(&format!(
                "[{last}, {}, {}, {}]",
                1000 + last,
                2000 + last,
                3000 + last
            )),
            "{output}"
        );
        assert!(
            output.ends_with(&format!(" {0} {0}", 3000 + last)),
            "{output}"
        );
    }
}

#[test]
fn everything_that_calls_a_function_can_yield() {
    let source = "
        class A is Sequence {
          construct new(x) { _x = Fiber.yield(x) }
          x { _x }
          x=(value) { _x = value }
          slow { Fiber.yield(\"slow\") }
          slow=(value) { _x = Fiber.yield(value) }
          +(other) { Fiber.yield(other) }
          iterate(i) { Fiber.yield(i) }
          iteratorValue(i) { Fiber.yield([i]) }
          toString { Fiber.yield(\"text\") }
        }
        class B is A {
          construct new() { super(\"super\") }
          slow { [super.slow, super.slow] }
        }
        var f = Fiber.new {
          var a = A.new(1)
          a.x = Fiber.yield(a.x)
          a.slow = 3
          var all = [a.x, a.slow, a + 5, \"%(a)-%(Fiber.yield(6))\", B.new().slow]
          for (x in a) all.add(x)
          return all
        }
        var count = 0
        var argument = null
        var seen = []
        while (!f.isDone) {
          seen.add(f.call(count > 13 ? false : \"v%(count)\"))
          count = count + 1
        }
        System.print(seen)";
    let expected = "[1, v1, 3, slow, 5, 6, text, super, slow, slow, null, [v11], v11, [v13], v13, [v3, v4, v5, v7-v6, [v9, v10], v12, false]]";
    assert_eq!(run(source), expected);
}

#[test]
fn a_comparer_can_yield() {
    let source = "
        var list = [5, 3, 8, 1, 9, 2]
        var f = Fiber.new { list.sort {|a, b| Fiber.yield([a, b]) } }
        var pair = f.call()
        var count = 0
        while (!f.isDone) {
          count = count + 1
          pair = f.call(pair[0] < pair[1])
        }
        System.print([pair, count > 5])
        var g = Fiber.new { list.sort {|a, b| Fiber.abort(\"no order\") } }
        System.print(g.try())";
    assert_eq!(run(source), "[[1, 2, 3, 5, 8, 9], true] no order");
}

#[test]
fn a_script_can_end_while_fibers_are_suspended() {
    let sources = [
        "var main = Fiber.current
        var f = Fiber.new {
          var x = [1]
          System.print(\"suspend\")
          System.print(Fiber.suspend())
          System.print(x)
          return \"to main\"
        }
        System.print(f.call())
        System.print(\"end of the first script\")",
        "System.print([f.isDone, main.isDone])\nf.transfer(\"resumed\")\nSystem.print(\"no\")",
        "System.print([f.isDone, main.isDone])",
    ];
    assert_eq!(
        run_all(sources),
        [
            "suspend",
            "[false, false] resumed [1] to main end of the first script",
            "[true, true]"
        ]
    );
}

#[test]
fn the_main_fiber_can_yield() {
    let sources = [
        "var main = Fiber.current\nSystem.print(Fiber.yield(1))\nreturn 5",
        "System.print(main.call(2))\nSystem.print(Fiber.new { Fiber.yield(3) }.call())\nmain.call()",
        "System.print(4)",
    ];
    assert_eq!(
        run_all(sources),
        ["", "2 5 3 !Cannot call a finished fiber.", "4"]
    );
    assert_eq!(run("Fiber.current.call()"), " !Cannot call root fiber.");
}

#[test]
fn the_vm_works_after_an_error_in_any_fiber() {
    let sources = [
        "var f
        var get
        var g = Fiber.new {
          var x = [7]
          get = Fn.new { x }
          Fiber.yield()
          System.print(x)
        }
        g.call()
        f = Fiber.new { Fiber.new { null.oops }.call() }
        f.call()",
        "System.print([f.error, f.isDone])\nSystem.print(get.call())\ng.call()",
        "g.call()",
        "System.print(1)",
    ];
    assert_eq!(
        run_all(sources),
        [
            " !Null does not implement 'oops'.",
            "[Null does not implement 'oops'., true] [7] [7]",
            " !Cannot call a finished fiber.",
            "1"
        ]
    );
}

#[test]
fn a_fiber_can_resume_itself() {
    let source = "
        var f
        f = Fiber.new {
          var x = [1]
          System.print(Fiber.current.transfer(2))
          System.print(f.call(3))
          System.print(Fiber.yield(4))
          System.print(x)
        }
        f.transfer()";
    assert_eq!(run(source), "2 3 4 [1]");
    // It can't return to itself.
    let source = "
        var f
        f = Fiber.new { System.print(f.METHOD(3)) }
        f.transfer()";
    for method in ["call", "try"] {
        assert_eq!(
            run(&source.replace("METHOD", method)),
            "3 !Cannot return to a finished fiber."
        );
    }
}

#[test]
fn returning_to_a_fiber_that_ended_is_an_error() {
    let source = "
        var main = Fiber.current
        var a
        var b = Fiber.new {
          a.transfer()
          WAIT
        }
        a = Fiber.new {
          b.call()
          END
        }
        a.try()
        b.transfer()";
    for (wait, end, message) in [
        ("1", "1", "Cannot return to a finished fiber."),
        ("Fiber.yield()", "1", "Cannot return to a finished fiber."),
        ("1", "null.oops", "Cannot return to an aborted fiber."),
        ("null.foo", "1", "Null does not implement 'foo'."),
    ] {
        let source = source.replace("WAIT", wait).replace("END", end);
        assert_eq!(run(&source), format!(" !{message}"));
    }
    // An error with nowhere to go is not lost.
    let source = source.replace("b.call()", "b.try()");
    let source = source.replace("WAIT", "null.foo").replace("END", "1");
    assert_eq!(run(&source), " !Null does not implement 'foo'.");
}

#[test]
fn each_fiber_has_its_own_call_depth() {
    let source = "
        class A {
          static down(n) { n == 0 ? Fiber.yield(\"deep\") : down(n - 1) }
        }
        var fibers = (1..5).map {|i| Fiber.new { A.down(80) } }.toList
        System.print(fibers.map {|f| f.call() }.toList)
        System.print(Fiber.new { A.down(200) }.try())
        fibers.each {|f| f.call() }
        System.print(fibers.all {|f| f.isDone })";
    for config in configs() {
        let (mut vm, output) = vm(Config {
            max_call_depth: 100,
            ..config
        });
        vm.interpret("main", source).unwrap();
        assert_eq!(
            take(&output),
            "[deep, deep, deep, deep, deep] Stack overflow. true"
        );
    }
}

/// Fibers that call each other without end.
const ENDLESS: &str = "
    var count = 0
    var next
    next = Fn.new {
      count = count + 1
      Fiber.new(next).call()
    }
    next.call()";

#[test]
fn endless_fibers_run_out_of_memory() {
    let (mut vm, output) = vm(Config {
        max_heap_size: 50 << 20,
        ..Config::default()
    });
    let error = runtime_error(vm.interpret("main", ENDLESS));
    assert_eq!(error.message, "Out of memory.");
    // The memory is free again.
    vm.interpret(
        "main",
        "System.print(count > 100000)\nSystem.gc()\nSystem.print([1])",
    )
    .unwrap();
    assert_eq!(take(&output), "true [1]");

    // A caught error goes through all of them.
    let source = "count = 0\nSystem.print(Fiber.new(next).try())\nSystem.print(count > 100000)";
    vm.interpret("main", source).unwrap();
    assert_eq!(take(&output), "Out of memory. true");
}

#[test]
fn a_tree_of_fibers_runs_out_of_memory() {
    let source = "
        var grow
        grow = Fn.new {|depth|
          var children = []
          if (depth > 0) {
            for (i in 1..2) {
              var child = Fiber.new(grow)
              child.call(depth - 1)
              children.add(child)
            }
          }
          Fiber.yield()
          System.print(children)
        }
        var root = Fiber.new(grow)
        root.call(20)";
    let (mut vm, output) = vm(Config {
        max_heap_size: 50 << 20,
        ..Config::default()
    });
    let error = runtime_error(vm.interpret("main", source));
    assert_eq!(error.message, "Out of memory.");
    vm.interpret("main", "root = null\nSystem.gc()\nSystem.print([1])")
        .unwrap();
    assert_eq!(take(&output), "[1]");
}

#[test]
fn unreachable_fibers_are_freed() {
    // Much more than fits if they are kept, also with the stacks of large ones.
    let source = "
        class A {
          static down(n) { n == 0 ? Fiber.yield() : down(n - 1) }
        }
        for (i in 1..COUNT) {
          var f = Fiber.new { A.down(DEPTH) }
          var g = Fiber.new { f }
          var h
          h = Fiber.new { Fiber.yield([f, g, h]) }
          f.call()
          h.call()
        }
        System.print(\"done\")";
    for (count, depth) in [("20000", "1"), ("2000", "100")] {
        let (mut vm, output) = vm(Config {
            max_heap_size: 2 << 20,
            ..Config::default()
        });
        let source = source.replace("COUNT", count).replace("DEPTH", depth);
        vm.interpret("main", &source).unwrap();
        assert_eq!(take(&output), "done");
        assert!(vm.stats().collections > 5);
    }
}

#[cfg(feature = "meta")]
#[test]
fn compiled_code_belongs_to_the_module_that_a_fiber_runs() {
    let source = "
        import \"meta\" for Meta
        var x = 1
        Fiber.new { Meta.eval(\"x = Fiber.yield(x + 1)\") }.call()
        var f = Fiber.new { Meta.eval(\"x = Fiber.yield(x + 1)\") }
        System.print(f.call())
        f.call(5)
        System.print(x)";
    assert_eq!(run(source), "2 5");
}
