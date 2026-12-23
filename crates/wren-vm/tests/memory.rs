//! Compares the memory that a VM really uses with its limit.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::rc::Rc;

use wren_vm::{Config, Error, Vm};

/// Counts the memory of each thread, and can refuse to give it more.
struct Counting;

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    /// Large allocations fail if they lead to more than this.
    static AVAILABLE: Cell<usize> = const { Cell::new(isize::MAX as usize) };
}

/// Smaller allocations always succeed.
const LARGE: usize = 2000;

// SAFETY: `System` does the work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.get().wrapping_add(layout.size());
        if layout.size() >= LARGE && live as isize > AVAILABLE.get() as isize {
            return std::ptr::null_mut();
        }
        LIVE.set(live);
        // A thread can free what another one allocated.
        if live as isize > PEAK.get() as isize {
            PEAK.set(live);
        }
        // SAFETY: the caller's promise.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        LIVE.set(LIVE.get().wrapping_sub(layout.size()));
        // SAFETY: the caller's promise.
        unsafe { System.dealloc(memory, layout) };
    }

    // `realloc` stays the default, which copies. The old and the new memory then
    // both count, as they do on systems that can't extend it.
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How much more than the limit a VM may use.
const EXCESS: usize = if cfg!(debug_assertions) {
    120_000
} else {
    50_000
};

fn config(limit: usize) -> Config {
    Config {
        max_heap_size: limit,
        initial_heap_size: 1 << 20,
        min_heap_size: 1 << 16,
        ..Config::default()
    }
}

/// Runs scripts one after the other in the same VM. Returns the outcome of each,
/// and the most memory that was in use.
fn run<const N: usize>(config: Config, scripts: [&str; N]) -> ([String; N], usize) {
    let output = Rc::new(RefCell::new(String::with_capacity(1 << 16)));
    let written = output.clone();
    let before = LIVE.get();
    PEAK.set(before);
    let mut vm = Vm::new(Config {
        write: Box::new(move |text| {
            written
                .borrow_mut()
                .push_str(std::str::from_utf8(text).unwrap());
        }),
        ..config
    });
    let outcomes = scripts.map(|script| {
        let result = vm.interpret("main", script);
        let mut text = output.take().trim_end().replace('\n', " ");
        match result {
            Ok(()) => (),
            Err(Error::Runtime(error)) => text = format!("{text}!{}", error.message),
            Err(Error::Compile(error)) => panic!("{error}"),
        }
        text
    });
    (outcomes, PEAK.get() - before)
}

const STILL_WORKS: &str = "
    var list = (1..1000).map {|i| \"%(i)\" }.toList
    System.print(list.count)";

/// Runs a script that needs more than there is, with several limits.
fn exhaust(script: &str, errors: &[&str]) {
    for limit in [700_000, 3_000_000] {
        let peak = fails(limit, script, errors);
        // Growing a list or string needs the old and the new memory at once.
        assert!(peak >= limit / 2, "only {peak} bytes with limit {limit}");
    }
}

/// Runs a script that needs more than the limit. Returns the most memory in use.
fn fails(limit: usize, script: &str, errors: &[&str]) -> usize {
    let (outcomes, peak) = run(config(limit), [script, STILL_WORKS]);
    let [error, afterwards] = outcomes;
    assert!(errors.contains(&&*error), "{error} with limit {limit}");
    assert_eq!(afterwards, "1000", "limit {limit}");
    assert!(peak <= limit + EXCESS, "{peak} bytes with limit {limit}");
    peak
}

const NO_MEMORY: &str = "!Out of memory.";
const TOO_DEEP: &str = "!Stack overflow.";

fn runs_out(script: &str) {
    exhaust(script, &[NO_MEMORY]);
}

/// The script asks for too much at once.
fn asks_too_much(script: &str) {
    for limit in [700_000, 3_000_000] {
        fails(limit, script, &[NO_MEMORY]);
    }
}

#[test]
fn strings_are_limited() {
    runs_out("{\n var s = \"ab\"\n while (true) s = s + s\n}");
    runs_out("{\n var s = \"\"\n var t = \"x\" * 5000\n while (true) s = s + t\n}");
    runs_out("{\n var l = []\n while (true) l.add(\"abc\" + \"def\")\n}");
    asks_too_much("{\n var s = \"some text \" * 1000000\n}");
    runs_out("{\n var s = \",\" * 100000\n var l = s.split(\",\")\n while (true) l = [l, s.split(\",\")]\n}");
    runs_out("{\n var s = \"é\" * 50000\n var l = []\n while (true) l.add(s[-1..0])\n}");
    runs_out(
        "{\n var l = []\n for (i in 1..200000) l.add(i)\n while (true) l = [l.join(\",\"), l]\n}",
    );
}

#[test]
fn lists_are_limited() {
    runs_out("{\n var l = []\n while (true) l.add(1)\n}");
    runs_out("{\n var l = []\n while (true) l.insert((l.count / 2).floor, l)\n}");
    runs_out("{\n var l = []\n while (true) l.add([])\n}");
    runs_out("{\n var l = []\n while (true) l.add([1])\n}");
    asks_too_much("List.filled(10000000, 0)");
    runs_out("{\n var l = List.filled(10000, 0)\n while (true) l = [l, List.filled(10000, l)]\n}");
    runs_out("{\n var l = [1, 2, 3]\n while (true) l = l + l\n}");
    runs_out("(1..1000000000).toList");
    runs_out("{\n var l = List.filled(20000, 0)\n while (true) l = [l[0], l, List.filled(20000, 0)[0..-1]]\n}");
}

#[test]
fn maps_are_limited() {
    runs_out("{\n var m = {}\n var i = 0\n while (true) m[i = i + 1] = i\n}");
    runs_out("{\n var m = {}\n var i = 0\n while (true) m[\"%(i = i + 1)\"] = [i]\n}");
    runs_out("{\n var l = []\n while (true) l.add({1: 1})\n}");
}

#[test]
fn small_objects_are_limited() {
    let class = "class A {\n construct new(x) {\n  _x = x\n }\n}\n";
    runs_out(&format!(
        "{class}{{\n var a\n while (true) a = A.new(a)\n}}"
    ));
    runs_out(&format!(
        "{class}{{\n var l = []\n while (true) l.add(A.new(1))\n}}"
    ));
    runs_out("{\n var l = []\n while (true) l.add(1..2)\n}");
    runs_out("{\n var l = []\n while (true) {\n  var i = l\n  l.add(Fn.new { i })\n }\n}");
    runs_out("{\n var l = []\n while (true) {\n  class A {}\n  l.add(A)\n }\n}");
}

#[test]
fn code_without_calls_and_loops_is_limited() {
    for allocate in [
        "1..2",
        "[]",
        "{}",
        "\"a\" + \"b\"",
        "Fn.new { 1 }",
        "4.toString",
    ] {
        let script = format!(
            "{{\nvar l = []\nvar f = Fn.new {{\n{}}}\nwhile (true) l.add(f.call())\n}}",
            format!("{allocate}\n").repeat(100)
        );
        runs_out(&script);
        let limit = 6_000_000;
        let script = format!(
            "var f = Fn.new {{\n{}}}\nfor (i in 1..100) f.call()",
            format!("{allocate}\n").repeat(2000)
        );
        let (outcomes, peak) = run(config(limit), [&script]);
        assert_eq!(outcomes, [""]);
        assert!(peak <= limit + EXCESS, "{peak} bytes for {allocate}");
    }
}

#[test]
fn recursion_is_limited() {
    exhaust("class A {\n static f() { f() }\n}\nA.f()", &[TOO_DEEP]);
    exhaust(
        "class A {\n static f(x) { [x, f([x])] }\n}\nA.f(1)",
        &[TOO_DEEP],
    );
    exhaust(
        "var f\nf = Fn.new {|a, b, c| 1 + f.call(1, 2, 3) }\nf.call(1, 2, 3)",
        &[TOO_DEEP],
    );
}

#[test]
fn fibers_are_limited() {
    runs_out("{\n var l = []\n while (true) l.add(Fiber.new { 1 })\n}");
    runs_out("{\n var l = []\n while (true) {\n  var f = Fiber.new { Fiber.yield(1) }\n  f.call()\n  l.add(f)\n }\n}");
    // A fiber may also lack memory for its stack.
    exhaust(
        "{\n var f\n f = Fn.new { Fiber.new(f).call() }\n f.call()\n}",
        &[NO_MEMORY, TOO_DEEP],
    );
    exhaust("class A {\n static down(n) { n == 0 ? Fiber.yield() : [down(n - 1)] }\n}
        {\n var l = []\n while (true) {\n  var f = Fiber.new { A.down(100) }\n  f.call()\n  l.add(f)\n }\n}", &[NO_MEMORY, TOO_DEEP]);
}

#[test]
fn memory_of_one_kind_can_be_used_for_another() {
    // Keeps few objects of each kind, but wherever the last ones are.
    let mut script = String::new();
    for create in [
        "[]",
        "{}",
        "1..2",
        "\"a\" + \"b\"",
        "Fn.new { 1 }",
        "Fiber.new { 1 }",
        "Map",
        "A.new()",
        "B.new()",
    ] {
        write!(
            script,
            "{{\nvar l = []\nfor (i in 1..10000) l.add({create})\nkept.add(l[-1])\n}}\n"
        )
        .unwrap();
    }
    let script = format!("class A {{\nconstruct new() {{}}\n}}\nclass B {{\nconstruct new() {{ _a = _b = _c = 1 }}\n}}\nvar kept = []\n{script}System.print(kept.count)");
    let limit = 4_000_000;
    let (outcomes, peak) = run(config(limit), [&script]);
    assert_eq!(outcomes, ["9"]);
    assert!(peak <= limit + EXCESS, "{peak}");
}

#[test]
#[cfg(feature = "meta")]
fn compiling_is_limited() {
    let compile = "import \"meta\" for Meta\n";
    // Each has other parts of the compiler use the most memory.
    for line in [
        "1\\n",
        "a.b + 1\\n",
        "[1, 2, 3]\\n",
        "Fn.new { 1 }\\n",
        "\\\"%(1)\\\"\\n",
        "@\\n",
        ")\\n",
        "{}\\n",
        "(1 +\\n",
        "class A { foo(a) { a } }\\n",
    ] {
        let body = format!(
            "{{\nvar s = \"{line}\"\nwhile (true) {{\n Meta.compile(s)\n s = s + s\n}}\n}}"
        );
        runs_out(&format!("{compile}{body}"));
    }
    runs_out(&format!(
        "{compile}{{\nvar l = []\nwhile (true) l.add(Meta.compile(\"1 + 1\"))\n}}"
    ));
    // Sources of ordinary size compile.
    let (outcomes, peak) = run(
        config(1_000_000),
        [&format!(
            "{compile}System.print(Meta.compile(\"1 + 2 // text\\n\" * 100).arity)"
        )],
    );
    assert_eq!(outcomes, ["0"]);
    assert!(peak <= 1_000_000 + EXCESS, "{peak}");
}

#[test]
fn long_scripts_are_limited() {
    asks_too_much(&"1\n".repeat(100_000));
}

#[test]
fn garbage_makes_room() {
    // Each allocates much more than there is, but little at a time.
    for script in [
        "for (i in 1..200) \"some text \" * 100",
        "for (i in 1..100) List.filled(10000, 0)",
        "for (i in 1..20) (1..5000).toList",
        "for (i in 1..20) {\n var m = {}\n for (i in 1..1000) m[i] = i\n}",
        "for (i in 1..50) Fiber.new { List.filled(10000, 0) }.call()",
        "class A {\n static f(n) { n == 0 ? List.filled(10000, 0) : f(n - 1) }\n}\nfor (i in 1..30) A.f(1000)",
    ] {
        let limit = 700_000;
        let (outcomes, peak) = run(config(limit), [script]);
        assert_eq!(outcomes, [""], "{script}");
        assert!(peak <= limit + EXCESS, "{peak} bytes for {script}");
    }
}

#[test]
fn garbage_between_other_objects_makes_room() {
    for create in [
        "A.new()",
        "[]",
        "1..2",
        "Fn.new { i }",
        "\"a\" + \"b\"",
        "{}",
    ] {
        // Uses all memory, half of it for garbage, and then goes on with as much.
        let script = format!(
            "class A {{\nconstruct new() {{ _a = _b = _c = 1 }}\n}}
            var l = List.filled(3000, null)
            for (i in 1..200000) {{
                var garbage = {create}
                l[(i / 2).floor % 3000] = {create}
            }}"
        );
        let limit = 900_000;
        let (outcomes, peak) = run(config(limit), [&script, STILL_WORKS]);
        assert_eq!(outcomes, ["", "1000"], "{create}");
        assert!(peak <= limit + EXCESS, "{peak} bytes for {create}");
    }
}

#[test]
fn a_failing_allocator_is_an_error() {
    for (script, error) in [
        ("{\n var s = \"ab\"\n while (true) s = s + s\n}", "!Out of memory."),
        ("{\n var l = []\n while (true) l.add(1)\n}", "!Out of memory."),
        ("{\n var l = []\n while (true) l.add([1..2, {}, Fn.new { l }, Fiber.new {}, \"%(l.count)\"])\n}", "!Out of memory."),
        ("{\n var m = {}\n var i = 0\n while (true) m[i = i + 1] = i\n}", "!Out of memory."),
        ("List.filled(10000000, 0)", "!Out of memory."),
        ("class A {\n static f() { f() }\n}\nA.f()", "!Stack overflow."),
        ("{\n var f\n f = Fn.new { Fiber.new(f).call() }\n f.call()\n}", "!Out of memory."),
        ("{\n var l = []\n while (true) {\n  class A {}\n  l.add(A)\n }\n}", "!Out of memory."),
    ] {
        AVAILABLE.set(LIVE.get().wrapping_add(3_000_000));
        let (outcomes, _) = run(Config::default(), [script, STILL_WORKS]);
        AVAILABLE.set(isize::MAX as usize);
        assert_eq!(outcomes, [error, "1000"], "{script}");
    }
}

#[test]
fn deep_recursion_works() {
    let (outcomes, _) = run(
        Config::default(),
        [
            "System.print((1..11000).toList.sort().count)"
                .replace(
                    "11000",
                    if cfg!(debug_assertions) {
                        "3000"
                    } else {
                        "11000"
                    },
                )
                .as_str(),
            "class A {\n static f(n) { n == 0 ? 0 : 1 + f(n - 1) }\n}\nSystem.print(A.f(200000))",
        ],
    );
    assert_eq!(
        outcomes,
        [
            if cfg!(debug_assertions) {
                "3000"
            } else {
                "11000"
            },
            "200000"
        ]
    );
}

#[test]
fn endless_recursion_ends_soon() {
    for script in [
        "class A {\n static f() { f() }\n}\nA.f()",
        "var f\nf = Fn.new {|a, b, c| 1 + f.call(1, 2, 3) }\nf.call(1, 2, 3)",
        "class A {\n toString { \"%(this)\" }\n construct new() {}\n}\nA.new().toString",
    ] {
        let (outcomes, peak) = run(Config::default(), [script, STILL_WORKS]);
        assert_eq!(outcomes, ["!Stack overflow.", "1000"]);
        println!("peak {peak}");
        assert!(peak < 200 << 20, "{peak}");
    }
}

/// The memory in use after running a script, and a collection.
fn used_after(vm: &mut Vm, script: &str) -> usize {
    vm.interpret("main", script).unwrap();
    vm.interpret("main", "System.gc()\nfor (i in 1..2) i")
        .unwrap();
    LIVE.get()
}

#[test]
fn a_large_stack_is_freed() {
    let class = "class A {\n static f(n) { n == 0 ? 0 : 1 + f(n - 1) }\n}\n";
    let mut vm = Vm::new(Config::default());
    let before = used_after(&mut vm, class);
    for script in [
        "A.f(100000)",
        "Fiber.new { A.f(100000) }.call()",
        "Fiber.new {\n A.f(100000)\n null.foo\n}.try()",
        "Fiber.new { A.f(1e9) }.try()",
        "var f = Fiber.new {\n A.f(100000)\n Fiber.yield()\n}\nf.call()",
    ] {
        let after = used_after(&mut vm, script);
        assert!(
            after < before + 50_000,
            "{} more after {script}",
            after - before
        );
    }
    drop(vm);
}

#[test]
fn code_is_freed() {
    let evals = if cfg!(debug_assertions) {
        20_000
    } else {
        1_000_000
    };
    let mut vm = Vm::new(config(usize::MAX));
    let define = "class Base {\n construct new() { _a = 1 }\n foo { _a }\n}\n";
    let mut before = used_after(&mut vm, define);
    if cfg!(feature = "meta") {
        before = used_after(&mut vm, "import \"meta\" for Meta");
        for source in [
            "1 + 1",
            "{\\nclass A is Base {\\nconstruct new() { super() }\\nfoo { super + 1.5 }\\nbar { Fn.new { [_b, \\\"text\\\"] } }\\n}\\n A.new().bar.call()\\n}",
        ] {
            let count = if source.len() > 10 { evals / 10 } else { evals };
            PEAK.set(LIVE.get());
            let after = used_after(&mut vm, &format!("for (i in 1..{count}) Meta.eval(\"{source}\")"));
            let peak = PEAK.get();
            println!("{source}: {} more, peak {}", after - before, peak - before);
            assert!(after < before + 100_000, "{} more", after - before);
            assert!(peak < before + 2_500_000, "peak {} more", peak - before);
        }
    }
    PEAK.set(LIVE.get());
    for number in 0..evals / 10 {
        // The number makes other constants.
        vm.interpret("main", &format!("Fn.new {{ \"%({number}) text\" }}.call()"))
            .unwrap();
    }
    assert!(
        PEAK.get() < before + 2_500_000,
        "peak {} more",
        PEAK.get() - before
    );
    let after = used_after(&mut vm, "");
    assert!(after < before + 100_000, "{} more", after - before);
}

#[test]
fn a_superclass_is_freed() {
    let mut vm = Vm::new(config(usize::MAX));
    let source = "class Outer {
          static define(base) {
            class Inner is (base) {
              construct new(i) {
                super(i)
              }
              get { super.get + 1 }
            }
            return Inner
          }
          static base() {
            class Base {
              construct new(i) { _i = i }
              get { _i }
            }
            return Base
          }
        }
        var use = Fn.new {|i| Outer.define(Outer.base()).new(i).get }
        for (i in 1..10) use.call(i)";
    let before = used_after(&mut vm, source);
    let after = used_after(
        &mut vm,
        "for (i in 1..3000) if (use.call(i) != i + 1) Fiber.abort(\"wrong\")",
    );
    assert!(after < before + 100_000, "{} more", after - before);
}
