//! Scripts that never end, and the budget that stops them.

#![cfg(all(feature = "budget", feature = "macros"))]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use wren::prelude::*;

const SPENT: &str = "Out of budget.";

/// Foreign methods that let Wren code run for longer.
#[derive(WrenForeign, Default)]
struct Rust {}

#[wren_methods]
impl Rust {
    #[wren(static)]
    fn call(vm: &mut Vm, body: Function) -> Result<Handle, Error> {
        vm.call(&body, ())?.to()
    }

    /// Calls the function until that fails.
    #[wren(static)]
    fn repeat(vm: &mut Vm, body: Function) -> Result<(), Error> {
        loop {
            vm.call(&body, ())?;
        }
    }

    /// Doesn't tell the script about errors.
    #[wren(static)]
    fn ignore(vm: &mut Vm, body: Function) {
        let _ = vm.call(&body, ());
    }

    #[wren(static)]
    fn plain() {}

    #[wren(static, name = "setBudget")]
    fn set_budget(vm: &mut Vm, calls: Option<u64>) {
        vm.set_budget(calls);
    }
}

fn vm() -> Vm {
    let config = Config {
        bindings: Bindings::new().add::<Rust>(),
        // Each module imports the next one.
        load_module: Some(Box::new(|name| {
            let number: u32 = name.strip_prefix('m')?.parse().ok()?;
            Some(format!("import \"m{}\"", number + 1))
        })),
        max_heap_size: 100 << 20,
        ..Config::default()
    };
    let mut vm = Vm::new(config);
    vm.interpret("main", &Rust::to_wren()).unwrap();
    vm
}

fn message(result: Result<(), Error>) -> String {
    match result {
        Ok(()) => "no error".into(),
        Err(Error::Runtime(error)) => error.message,
        Err(error) => panic!("{error}"),
    }
}

/// Runs a script with a budget that is less than any other limit.
fn run(source: &str) -> String {
    let mut vm = vm();
    vm.set_budget(Some(5000));
    message(vm.interpret("main", source))
}

#[test]
fn endless_scripts_are_stopped() {
    for source in [
        "while (true) {}",
        "while (true) { if (1 == 1) continue }",
        "for (i in 1..1/0) {}",
        "class Endless is Sequence {
            construct new() {}
            iterate(i) { 1 }
            iteratorValue(i) { i }
        }
        Endless.new().each {|i| }",
        // Recursion
        "class A { static f() { f() } }
        A.f()",
        "class A { static x { this.x + 1 } }
        A.x",
        "class A {
            construct new() {}
            +(other) { this + other }
        }
        A.new() + 1",
        "class A {
            construct new() { A.new() }
        }
        A.new()",
        "class A {
            construct new() {}
            f() { this.f() }
        }
        class B is A {
            construct new() {}
            f() { super.f() }
        }
        B.new().f()",
        "class A {
            construct new() {}
            toString { \"%(this)\" }
        }
        System.print(A.new())",
        "var f
        f = Fn.new { f.call() }
        f.call()",
        // Fibers
        "var f
        f = Fn.new { Fiber.new(f).call() }
        f.call()",
        "var f
        f = Fn.new { Fiber.new(f).transfer() }
        f.call()",
        "var a
        var b
        a = Fiber.new { while (true) b.transfer() }
        b = Fiber.new { while (true) a.transfer() }
        a.call()",
        "var generator = Fiber.new { while (true) Fiber.yield(1) }
        while (true) generator.call()",
        // Catching the error
        "while (true) Fiber.new { while (true) {} }.try()",
        "var f
        f = Fn.new {
            Fiber.new(f).try()
            Fiber.new(f).try()
        }
        f.call()",
        // Rust
        "Rust.repeat {}",
        "var f
        f = Fn.new { Rust.call(f) }
        while (true) Fiber.new(f).try()",
        "while (true) Rust.ignore { while (true) {} }",
        "while (true) Rust.plain()",
        // Other code
        "import \"m1\"",
        "import \"meta\" for Meta
        var f = \"\"
        f = \"Meta.eval(f)\"
        Meta.eval(f)",
    ] {
        let error = run(source);
        assert_eq!(error, SPENT, "{source}");
    }
    // Ends because the last `try()` returns the error, and nothing is called after that.
    let source = "var f\nf = Fn.new { Fiber.new(f).try() }\nf.call()";
    assert_eq!(run(source), "no error");
}

#[test]
fn each_iteration_and_call_counts() {
    // The first one is for running the script.
    for (cost, source) in [
        (1, "var x = 1 + 2\nx = [x, x].count"),
        (4, "for (i in 1..3) {}"),
        (3, "var f = Fn.new { 1 }\nf.call()\nf.call()"),
        (2, "class A { static x { 1 } }\nA.x"),
        (2, "Rust.plain()"),
        // The function, the foreign method, and its call.
        (3, "Rust.call { 1 }"),
        // To the fiber, back, and to it again.
        (4, "var f = Fiber.new { Fiber.yield() }\nf.call()\nf.call()"),
    ] {
        let mut vm = vm();
        vm.set_budget(Some(cost));
        assert_eq!(
            message(vm.interpret("main", source)),
            "no error",
            "{source}"
        );
        assert_eq!(vm.budget(), Some(0), "{source}");
        vm.set_budget(Some(cost - 1));
        let again = source.replace("var ", "").replace("class A", "class B");
        assert_eq!(message(vm.interpret("main", &again)), SPENT, "{source}");
    }
}

#[test]
fn a_spent_budget_stays_spent() {
    let mut vm = vm();
    vm.interpret(
        "main",
        "var log = []
        var f = Fn.new { log.add(\"called\") }",
    )
    .unwrap();
    vm.set_budget(Some(100));
    let source = "
        var fiber = Fiber.new { while (true) {} }
        log.add(\"start\")
        fiber.try()
        log.add(\"end\")";
    // Without loops and calls, the script can end.
    vm.interpret("main", source).unwrap();
    assert_eq!(message(vm.interpret("main", "")), SPENT);
    let f: Function = vm.variable("main", "f").unwrap().to().unwrap();
    let error = vm.call(&f, ()).map(drop);
    assert_eq!(message(error), SPENT);

    let log = |vm: &Vm| -> Vec<String> { vm.variable("main", "log").unwrap().to().unwrap() };
    assert_eq!(log(&vm), ["start", "end"]);
    let error: String = {
        vm.set_budget(None);
        assert_eq!(vm.budget(), None);
        vm.interpret("main", "var error = fiber.error").unwrap();
        vm.variable("main", "error").unwrap().to().unwrap()
    };
    assert_eq!(error, SPENT);
    vm.call(&f, ()).unwrap();
    vm.interpret("main", "for (i in 1..1000) f").unwrap();
    assert_eq!(log(&vm), ["start", "end", "called"]);
}

#[test]
fn the_error_has_a_stack_trace() {
    let mut vm = vm();
    vm.set_budget(Some(100));
    let source = "class A {\n  static f() {\n    while (true) {}\n  }\n}\nA.f()";
    let error = vm.interpret("main", source).unwrap_err();
    let trace = "Out of budget.\n[main line 3] in f()\n[main line 6] in (script)";
    assert_eq!(error.to_string(), trace);

    vm.set_budget(Some(0));
    let error = vm.interpret("main", "\nA.f()").unwrap_err();
    assert_eq!(
        error.to_string(),
        "Out of budget.\n[main line 2] in (script)"
    );
}

#[test]
fn a_foreign_method_can_change_the_budget_of_its_caller() {
    let mut vm = vm();
    let result = vm.interpret("main", "Rust.setBudget(100)\nwhile (true) {}");
    assert_eq!(message(result), SPENT);

    vm.set_budget(Some(100));
    // It has no limit any more, and gets another one later.
    let source = "
        var count = 0
        Rust.setBudget(null)
        while (count < 1000) count = count + 1
        Rust.call { Rust.setBudget(100) }
        while (true) count = count + 1";
    assert_eq!(message(vm.interpret("main", source)), SPENT);
    let count: u32 = vm.variable("main", "count").unwrap().to().unwrap();
    assert!((1050..=1101).contains(&count), "{count}");
}

#[test]
fn it_does_not_matter_which_loop_runs() {
    // Changes the loop at each level of nested calls, with garbage collections.
    let output = Rc::new(RefCell::new(String::new()));
    let written = output.clone();
    let mut vm = Vm::new(Config {
        write: Box::new(move |text| {
            written
                .borrow_mut()
                .push_str(&String::from_utf8_lossy(text));
        }),
        bindings: Bindings::new().add::<Rust>(),
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..Config::default()
    });
    vm.interpret("main", &Rust::to_wren()).unwrap();
    let source = "
        var run
        run = Fn.new {|depth|
            var before = [depth, \"%(depth)\"]
            Rust.setBudget(depth % 2 == 0 ? 100000 : null)
            var inner = depth == 0 ? 0 : Rust.call { run.call(depth - 1) }
            var fiber = Fiber.new { Fiber.yield(before[1]) }
            return [before[0], fiber.call(), inner]
        }
        System.print(run.call(4))";
    vm.interpret("main", source).unwrap();
    assert_eq!(
        *output.borrow(),
        "[4, 4, [3, 3, [2, 2, [1, 1, [0, 0, 0]]]]]\n"
    );
}

#[test]
fn going_through_much_data_counts() {
    let setup = "
        import \"meta\" for Meta
        var list = List.filled(1000000, 0)
        var text = \"a\"
        for (i in 1..20) text = text + text
        var same = text + \"a\"
        text = text + \"a\"
        var end = text + \"b\"
        var twice = Fn.new {|f|
            f.call()
            f.call()
        }";
    for source in [
        "List.filled(1000000, 0)",
        "list.insert(0, 0)",
        "list.removeAt(0)",
        "list.indexOf(1)",
        "list[0..-1]",
        "text + text",
        "text == same",
        "text.contains(\"b\")",
        "end.contains(end)",
        "text.indexOf(\"b\", 1)",
        "text.startsWith(text)",
        "text.endsWith(text)",
        "text[1..-1]",
        "System.write(text)",
        "Meta.compile(text)",
        "{}[text]",
    ] {
        let mut vm = vm();
        vm.interpret("main", setup).unwrap();
        vm.set_budget(Some(900));
        let source = format!("twice.call {{ {source} }}");
        assert_eq!(message(vm.interpret("main", &source)), SPENT, "{source}");
    }
}

#[test]
fn searching_does_not_take_forever() {
    let mut vm = vm();
    vm.set_budget(Some(100_000));
    let start = Instant::now();
    let source = "
        var a = \"a\"
        for (i in 1..20) a = a + a
        var needle = a + \"ba\"
        for (i in 1..3) a = a + a
        while (true) a.contains(needle)";
    assert_eq!(message(vm.interpret("main", source)), SPENT);
    assert!(start.elapsed().as_secs() < 30);
}

#[test]
fn searching_a_map_for_long_counts() {
    // All of these ranges have the same hash.
    let setup = "
        var map = {}
        var insert = Fn.new {|count|
            for (i in 1..count) map[i..i] = i
        }";
    let cost = |count: u64| {
        let mut vm = vm();
        vm.interpret("main", setup).unwrap();
        vm.set_budget(Some(u64::MAX));
        let source = format!("insert.call({count})");
        vm.interpret("main", &source).unwrap();
        u64::MAX - vm.budget().unwrap() - count
    };
    assert!(cost(500) < 10);
    let cost = cost(5000);
    // Without counting them, looking at 12 million entries would be free.
    assert!((8000..50_000).contains(&cost), "{cost}");
}

/// Garbage is only collected when an instruction fails because of too little memory.
/// Then it runs again.
#[test]
fn instructions_that_run_again_count_once() {
    let left = |max_heap_size| {
        let mut vm = Vm::new(Config {
            max_heap_size,
            initial_heap_size: usize::MAX,
            min_heap_size: usize::MAX,
            ..Config::default()
        });
        vm.set_budget(Some(1_000_000));
        let source = "
            var down
            down = Fn.new {|n| n == 0 ? [n] : down.call(n - 1) }
            var half = \"x\" * 10000
            for (i in 1..300) {
                Fiber.new { down.call(i * 10) }.call()
                var text = half + half
                text[1..-1]
                List.filled(3000, i)[0..-2]
            }";
        vm.interpret("main", source).unwrap();
        (vm.budget(), vm.stats().collections)
    };
    let (all, collections) = left(usize::MAX);
    assert_eq!(collections, 0);
    for limit in [1_000_000, 1_100_000, 1_300_000] {
        let (budget, collections) = left(limit);
        assert!(collections > 5, "{collections} with limit {limit}");
        assert_eq!(budget, all, "limit {limit}");
    }
}
