//! Compares the memory that a VM really uses with its limit.

#![cfg(feature = "macros")]

extern crate wren_vm as wren;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::rc::Rc;

use wren::prelude::*;
use wren::{Call, Class};

/// Counts the memory of each thread, and can refuse to give it more.
struct Counting;

thread_local! {
    /// Doesn't start at 0, because a thread can free what another one allocated.
    static LIVE: Cell<usize> = const { Cell::new(1 << 20) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    /// Large allocations fail if they lead to more than this.
    static AVAILABLE: Cell<usize> = const { Cell::new(isize::MAX as usize) };
    /// Larger allocations fail, like when memory is split into small parts.
    static LARGEST: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// Smaller allocations always succeed.
const LARGE: usize = 2000;

// SAFETY: `System` does the work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.get().wrapping_add(layout.size());
        let is_available =
            live as isize <= AVAILABLE.get() as isize && layout.size() <= LARGEST.get();
        if layout.size() >= LARGE && !is_available {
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
            Err(error) => panic!("{error}"),
        }
        text
    });
    (outcomes, PEAK.get().wrapping_sub(before))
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
    // Collecting garbage needs up to 1/32 and 1/256 of the memory.
    let allowed = limit + limit / 32 + limit / 256 + EXCESS;
    assert!(peak <= allowed, "{peak} bytes with limit {limit}");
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
        let limit = 6_200_000;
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
fn any_allocation_can_fail() {
    let script = "{
  var l = []
  while (true) l.add([1..2, {}, Fn.new { l }, Fiber.new {}, \"%(l.count)\"])
}";
    // Each amount ends at another allocation.
    for available in (1_000_000..1_100_000).step_by(9_999) {
        AVAILABLE.set(LIVE.get().wrapping_add(available));
        let (outcomes, _) = run(Config::default(), [script, STILL_WORKS]);
        AVAILABLE.set(isize::MAX as usize);
        assert_eq!(outcomes, ["!Out of memory.", "1000"], "{available}");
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
        PEAK.get().wrapping_sub(before)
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

/// Foreign methods in the module `host`.
fn bindings() -> Bindings {
    let mut bindings = Bindings::new();
    bindings
        .class("host", "Host")
        .static_method("text(_)", |call| {
            let text = "x".repeat(call.arg(1)?);
            call.returns(text)
        })
        .static_method("list(_)", |call| {
            let count = call.arg::<u32>(1)?;
            call.returns((0..count).map(|_| "text").collect::<Vec<_>>())
        });
    bindings.add::<Block>().add::<Nested>()
}

/// An object that only Rust knows the size of.
struct Block([u8; 1000]);

impl WrenForeign for Block {
    const MODULE: &'static str = "host";
    const NAME: &'static str = "Block";
    const CONSTRUCTOR: &'static str = "new()";

    fn construct(_: &Call<'_>) -> Result<Self, Error> {
        Ok(Self([1; 1000]))
    }

    fn bind(class: &mut Class<'_>) {
        class.method("first", |call| {
            let first = call.arg::<Ref<Self>>(0)?.0[0];
            call.returns(first)
        });
    }
}

#[derive(WrenForeign)]
#[wren_class(module = "host")]
struct Nested;

#[wren_methods]
impl Nested {
    #[wren(constructor)]
    fn new() -> Self {
        Self
    }

    /// Runs source code, and then a function.
    #[wren]
    fn run(&self, vm: &mut Vm, function: Function) -> Result<Handle, Error> {
        vm.interpret("other", "for (i in 1..20) \"some text \" * 100")?;
        let result = vm.call(&function, ("some text",))?;
        result.to()
    }
}

fn host_config(limit: usize) -> Config {
    Config {
        bindings: bindings(),
        load_module: Some(Box::new(|name| (name == "host").then(|| HOST.into()))),
        ..config(limit)
    }
}

/// What the module `host` declares.
const HOST: &str = "
foreign class Block {
  construct new() {}
  foreign first
}
foreign class Nested {
  construct new() {}
  foreign run(function)
}
class Host {
  foreign static text(length)
  foreign static list(count)
}";

const IMPORT: &str = "import \"host\" for Host, Block, Nested\n";

#[test]
fn values_from_foreign_methods_are_limited() {
    for create in ["Host.text(1000)", "Host.list(100)", "Block.new()"] {
        let limit = 1_000_000;
        // Rust code may exceed the limit by an eighth, and the loop ends then.
        let allowed = limit + limit / 8 + EXCESS;
        let script = format!("{IMPORT}{{\nvar l = []\nwhile (true) l.add({create})\n}}");
        let (outcomes, peak) = run(host_config(limit), [&script, STILL_WORKS]);
        assert_eq!(outcomes, [NO_MEMORY, "1000"], "{create}");
        assert!(peak <= allowed, "{peak} bytes for {create}");

        let script = format!("{IMPORT}for (i in 1..20000) {create}");
        let (outcomes, peak) = run(host_config(limit), [&script]);
        assert_eq!(outcomes, [""], "{create}");
        assert!(peak <= allowed, "{peak} bytes for {create}");
    }
}

#[test]
fn values_from_rust_are_limited() {
    let limit = 1_000_000;
    let text = "some text ".repeat(100);
    let numbers = vec![1; 1_000_000];
    let before = LIVE.get();
    PEAK.set(before);
    let mut vm = Vm::new(host_config(limit));
    let check_peak = || {
        let peak = PEAK.get().wrapping_sub(before);
        assert!(peak <= limit + limit / 8 + EXCESS, "{peak}");
    };
    let is_out_of_memory = |error: Error| error.to_string() == "Out of memory.";

    // What nothing refers to is freed.
    vm.interpret("main", "var twice = Fn.new {|text| text + text }")
        .unwrap();
    let twice: Function = vm.variable("main", "twice").unwrap().to().unwrap();
    for _ in 0..10_000 {
        let created = vm.create([&text, &text]).unwrap();
        vm.call(&twice, (&text,)).unwrap();
        vm.invoke(&created, "join(_)", (",",)).unwrap();
    }
    check_peak();

    let list = vm.create([0; 0]).unwrap();
    let mut items = vm.list_mut(&list).unwrap();
    let error = (0..).find_map(|_| items.push(&text).err());
    assert!(is_out_of_memory(error.unwrap()));
    // The list is alive, although it is the only thing that was in use.
    assert!(list.get(&vm).unwrap().to::<List>().unwrap().len() > 500);
    drop(list);

    vm.interpret("main", "var map = {}").unwrap();
    let map: Handle = vm.variable("main", "map").unwrap().to().unwrap();
    let mut entries = vm.map_mut(&map).unwrap();
    let error = (0..).find_map(|key| entries.insert(key, &text).err());
    assert!(is_out_of_memory(error.unwrap()));
    vm.invoke(&map, "clear()", ()).unwrap();

    let error = vm.create(numbers).unwrap_err();
    assert!(is_out_of_memory(error));
    vm.interpret("main", STILL_WORKS).unwrap();
    check_peak();
}

/// Collections in calls from foreign methods must not free what the waiting code
/// uses.
#[test]
fn nested_calls_can_collect_garbage() {
    let script = format!(
        "{IMPORT}
        var deep
        deep = Fn.new {{|n, text|
          if (n == 0) return [text + \"!\", (1..100).map {{|i| \"%(i)\" }}.toList.count]
          return [\"%(n)\", Nested.new().run {{|text| deep.call(n - 1, text) }}]
        }}
        for (i in 1..3) {{
          var before = \"before %(i)\"
          var result = deep.call(5, \"\")
          if (before != \"before %(i)\") Fiber.abort(\"wrong\")
          if (i == 3) System.print(result)
        }}"
    );
    for minimum in [0, 1 << 16] {
        let mut config = host_config(900_000);
        (config.initial_heap_size, config.min_heap_size) = (minimum, minimum);
        config.heap_growth_percent = if minimum == 0 { 0 } else { 50 };
        let (outcomes, peak) = run(config, [&script]);
        assert_eq!(
            outcomes,
            ["[5, [4, [3, [2, [1, [some text!, 100]]]]]]"],
            "{minimum}"
        );
        assert!(peak <= 900_000 + EXCESS, "{peak}");
    }
}

#[test]
fn nested_calls_without_memory_fail_cleanly() {
    let script = format!(
        "{IMPORT}
        var kept = []
        var error = Fiber.new {{
          Nested.new().run {{|text|
            while (true) kept.add(\"%(text) %(kept.count)\")
          }}
        }}.try()
        kept.clear()
        System.print(error)
        System.print(Nested.new().run {{|text| text }})"
    );
    for limit in [700_000, 3_000_000] {
        let (outcomes, peak) = run(host_config(limit), [&script, STILL_WORKS]);
        assert_eq!(outcomes, ["Out of memory. some text", "1000"]);
        assert!(peak <= limit + EXCESS, "{peak}");
    }
}

#[test]
fn defining_foreign_classes_again_needs_no_memory() {
    let mut vm = Vm::new(host_config(usize::MAX));
    let script = "{\nforeign class Block {\nconstruct new() {}\nforeign first\n}\n}";
    let run = |vm: &mut Vm, count| {
        for _ in 0..count {
            vm.interpret("host", script).unwrap();
        }
        vm.interpret("main", "System.gc()\nfor (i in 1..2) i")
            .unwrap();
        LIVE.get()
    };
    let before = run(&mut vm, 100);
    let after = run(&mut vm, 20_000);
    assert!(after < before + 100_000, "{} more", after - before);
}

#[test]
fn methods_are_limited_for_large_values() {
    let setup = "
        import \"meta\" for Meta
        import \"random\" for Random
        var long = Fn.new {|text, doublings|
            for (i in 1..doublings) text = text + text
            return text
        }
        var text = long.call(\"a\", 18)
        var needle = text[0...100000]
        var bad = long.call(\"\\xff\", 18)
        var digits = long.call(\"1\", 18)
        var lines = long.call(\"\n\", 17)
        var list = List.filled(30000, 1)
        var map = {}
        for (i in 1..12000) map[i] = i
    ";
    let limits = if cfg!(debug_assertions) {
        &[2_000_000][..]
    } else {
        &[1_100_000, 1_500_000, 2_000_000, 2_700_000, 3_600_000]
    };
    let mut problems = Vec::new();
    for script in [
        "text.contains(\"b\" + needle)",
        "text.indexOf(needle + \"b\" + needle)",
        "text.indexOf(\"b\" + needle, 5)",
        "text.startsWith(text)",
        "text.replace(\"b\", text)",
        "text.split(needle)",
        "text.trim(\"a\")",
        "text[-1..0]",
        "bad[0..-1]",
        "bad[-1..0]",
        "(text + text) == (text + text)",
        "map[text] = text",
        "map.remove(text)",
        "map.toString",
        "Num.fromString(digits)",
        "Num.fromString(\"0.\" + digits)",
        "Num.fromString(\"0x\" + digits)",
        "Num.fromString(bad)",
        "System.write(bad)",
        "Meta.getModuleVariables(text)",
        "Fiber.new { Meta.getModuleVariables(bad) }.try()",
        "Meta.eval(bad)",
        "Meta.compile(lines)",
        "Meta.compileExpression(lines)",
        "Meta.compile(lines + \")\")",
        "Meta.compile(\"/*\" + text)",
        "Meta.compile(\"// \" + text)",
        "Meta.compile(\"\\\"%(text)\\\"\")",
        "Meta.compile(\"\\\"\" + text)",
        "Meta.compile(text)",
        "Meta.compile(digits)",
        "Meta.compile(\"0x\" + digits)",
        "Meta.eval(\"foo.\" + text)",
        "Meta.eval(\"1.%(text)\")",
        "Meta.eval(\"import \\\"%(text)\\\"\")",
        "Meta.eval(\"class A%(text) is Num {}\")",
        "Meta.eval(\"class B%(text) {}\")",
        "Meta.eval(\"class C%(text) { construct new() {} }\nC%(text).new().toString\")",
        "Meta.eval(\"class C%(text) {}\nC%(text).foo\")",
        "Fiber.new { Fiber.abort(bad) }.try()",
        "list.join(text[0..5])",
        "list.toString",
        "list.sort()",
        "list + list",
        "list * 3",
        "list[-1..0]",
        "Random.new(1).sample(list, 20000)",
        "Random.new(1).shuffle(list)",
        "list.map {|i| i }.where {|i| true }.toList",
        "text.bytes.toList.count",
        "text.codePoints.toList.count",
    ] {
        let source = format!("{setup}\n{script}");
        for &limit in limits {
            let before = LIVE.get();
            let mut vm = Vm::new(config(limit));
            PEAK.set(before);
            // Errors are fine.
            let _ = vm.interpret("main", &source);
            let peak = PEAK.get().wrapping_sub(before);
            if peak > limit + limit / 28 + EXCESS {
                problems.push(format!("{script} needs {peak} with limit {limit}"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_huge_request_fails_without_using_the_memory_there_is() {
    let script = "
        System.print(Fiber.new { List.filled(4000000000, 0) }.try())
        System.print(\"ab\" * 2)";
    AVAILABLE.set(LIVE.get() + (100 << 20));
    let (outcomes, peak) = run(config(usize::MAX), [script, STILL_WORKS]);
    AVAILABLE.set(isize::MAX as usize);
    assert_eq!(outcomes, ["Out of memory. abab", "1000"]);
    assert!(peak < 10 << 20, "{peak}");
}

#[test]
fn memory_in_small_parts_is_an_error() {
    LARGEST.set(200_000);
    let grow = "{\n var l = []\n while (true) l.add(1)\n}";
    let (outcomes, _) = run(config(usize::MAX), [grow, STILL_WORKS]);
    LARGEST.set(usize::MAX);
    assert_eq!(outcomes, [NO_MEMORY, "1000"]);
}

#[test]
fn a_script_can_use_what_the_last_one_used() {
    let script = "{\n var l = []\n while (true) l.add(Fiber.new { 1 })\n}";
    for limit in (500_000..1_500_000).step_by(20_000) {
        fails(limit, script, &[NO_MEMORY]);
    }
}

#[test]
fn a_module_is_loaded_once() {
    let module = "{\nclass A {\n foo(x) { [x, x + 1] }\n}\n}\n".repeat(100);
    let garbage = "for (i in 1..20000) [i, \"%(i)\"]\nimport \"module\"";
    let mut imported = 0;
    for limit in (700_000..1_500_000).step_by(20_000) {
        let calls = Rc::new(Cell::new((0, 0)));
        let (load, resolve, module) = (calls.clone(), calls.clone(), module.clone());
        let mut vm = Vm::new(Config {
            resolve_module: Some(Box::new(move |_, name| {
                resolve.set((resolve.get().0 + 1, resolve.get().1));
                Some(name.into())
            })),
            load_module: Some(Box::new(move |_| {
                load.set((load.get().0, load.get().1 + 1));
                Some(module.clone())
            })),
            ..config(limit)
        });
        let result = vm.interpret("main", garbage);
        imported += usize::from(result.is_ok());
        assert_eq!(calls.get(), (1, 1), "{limit}: {result:?}");
    }
    assert!(imported > 10, "{imported}");
}

#[test]
fn garbage_does_not_keep_a_module_from_loading() {
    let mut module = String::new();
    for number in 0..60 {
        let name = number % 50;
        writeln!(
            module,
            "class A{number} {{
              construct new(x) {{ _x = x }}
              x {{ _x }}
              foo{name}(y) {{ [_x, y, \"text\"] }}
            }}"
        )
        .unwrap();
    }
    // Some objects stay between the garbage.
    let source = "
        var kept = []
        for (i in 1..20000) {
          var x = [i, \"%(i)\", 1..2]
          if (i % 500 == 0) kept.add(x)
        }
        import \"module\"";
    for limit in (2_200_000..5_000_000).step_by(100_000) {
        let module = module.clone();
        let config = Config {
            max_heap_size: limit,
            load_module: Some(Box::new(move |_| Some(module.clone()))),
            ..Config::default()
        };
        let (outcomes, _) = run(config, [source]);
        assert_eq!(outcomes, [""], "with limit {limit}");
    }
}

/// Whether a script of upstream's test suite works or runs out of memory, it stays
/// within the limit.
#[test]
fn scripts_of_the_test_suite_are_limited() {
    let test = concat!(env!("CARGO_MANIFEST_DIR"), "/../../ext/wren/test");
    let mut directories = vec![std::path::PathBuf::from(test)];
    let mut problems = Vec::new();
    let mut count = 0;
    while let Some(directory) = directories.pop() {
        // It may be missing in a package.
        for entry in std::fs::read_dir(directory).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !path.ends_with("benchmark") {
                    directories.push(path);
                }
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            for limit in [500_000, 800_000] {
                let before = LIVE.get();
                let mut vm = Vm::new(config(limit));
                PEAK.set(LIVE.get());
                // Errors are fine.
                let _ = vm.interpret("main", &source);
                let peak = PEAK.get().wrapping_sub(before);
                if peak > limit + limit / 28 + EXCESS {
                    problems.push(format!("{} with {limit}: {peak}", path.display()));
                }
            }
            count += 1;
        }
    }
    println!("{count} scripts");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// An instruction runs again after a collection. That must not go on forever if there
/// is room for each thing that it needs, but not for all of them.
#[test]
fn instructions_that_need_much_at_once_end() {
    // In small parts, as compiling needs much more memory.
    let mut methods = vec![String::new(); 100];
    let mut variables = methods.clone();
    for number in 0..10_000 {
        writeln!(methods[number / 100], "method{number}() {{}}").unwrap();
        writeln!(variables[number / 100], "var v{number}").unwrap();
    }
    for methods in &mut methods {
        *methods = format!("{{\nclass A {{\n{methods}}}\n}}");
    }
    methods.push("class A {\n method9999() {}\n}".into());
    variables.push("import \"meta\" for Meta".into());
    let step = if cfg!(debug_assertions) { 7 } else { 1 };
    let large = (3_000_000..3_600_000).step_by(20_000 * step);
    let mut cases = vec![(methods, "class B is A {}\nl.add(B)", large.clone())];
    if cfg!(feature = "meta") {
        let script = "l.add(Meta.getModuleVariables(\"main\"))";
        cases.push((variables, script, large));
    }
    for script in [
        "class A {}\nl.add(A)",
        "class A {\nfoo { super.toString }\n}\nclass B is A {\nbar { super.foo }\n}\nl.add(B)",
        "l.add(Fiber.new { 1 })",
        "l.add(Fn.new { l })",
        "l.add([l.count, \"%(l.count)\", 1..2, {1: 2}])",
        "l.add((1..300).toList)",
        "l.add((\"ab\" * 3000)[-1..0])",
        "l.add(Object.type.toString)",
    ] {
        cases.push((
            Vec::new(),
            script,
            (600_000..900_000).step_by(10_000 * step),
        ));
    }
    for (setup, script, limits) in cases {
        for limit in limits {
            let shown = format!("{script} with limit {limit}");
            let script = format!("{{\n var l = []\n while (true) {{\n{script}\n}}\n}}");
            let setup = setup.clone();
            let (sender, receiver) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut vm = Vm::new(config(limit));
                for part in setup {
                    vm.interpret("main", &part).unwrap();
                }
                drop(sender.send(vm.interpret("main", &script).unwrap_err().to_string()));
            });
            let result = receiver.recv_timeout(std::time::Duration::from_secs(20));
            let error = result.unwrap_or_else(|_| panic!("{shown} doesn't end"));
            assert!(error.starts_with("Out of memory."), "{shown}: {error}");
        }
    }
}

/// Objects that are in use can be far apart, with free memory between them that has
/// the wrong size for other objects.
#[test]
fn memory_between_objects_can_be_used_for_others() {
    let kinds = [
        "[]",
        "{}",
        "1..2",
        "\"a\" + \"b\"",
        "Fn.new { i }",
        "Fiber.new { i }",
        "A.new(i)",
        "B.new(i)",
    ];
    let mut script = String::from(
        "class A {\nconstruct new(i) { _i = i }\n}
        class B {\nconstruct new(i) { _a = _b = _c = i }\n}
        var kept = []\n",
    );
    for create in kinds {
        // Uses most of the memory, and then keeps one object of each 200.
        write!(
            script,
            "Fiber.new {{
              var l = []
              var i = 0
              while (true) l.add({create})
            }}.try()
            {{
              var l = []
              for (i in 1..12000) l.add({create})
              for (i in 0...60) kept.add(l[i * 200])
            }}\n"
        )
        .unwrap();
    }
    script += "System.print(kept.count)
        System.print(kept[60 * 3 + 5])
        System.print(kept[60 * 4 + 5].call())
        System.print(kept[-1] is B)";
    let limit = if cfg!(debug_assertions) {
        3_000_000
    } else {
        2_500_000
    };
    let (outcomes, peak) = run(config(limit), [&script, STILL_WORKS]);
    assert_eq!(outcomes, ["480 ab 1001 true", "1000"]);
    // Debug builds remember all places that ever had an object.
    if !cfg!(debug_assertions) {
        assert!(peak <= limit + limit / 28 + EXCESS, "{peak} bytes");
    }
}

/// An import finds memory between objects like other code, also if its source needs
/// more than is free after a collection.
#[test]
fn imports_can_use_memory_between_objects() {
    let mut module = String::new();
    for i in 0..150 {
        write!(module, "class C{i} {{\nconstruct new(a) {{ _a = [a, {{}}] }}\nfoo{i}(x) {{ x + _a.count }}\n}}\nvar v{i} = C{i}.new(\"{i}\")\n").unwrap();
    }
    let fill = "var kept = []
        {
          var l = []
          for (i in 1..20000) l.add([])
          for (i in 0...100) kept.add(l[i * 200])
        }";
    let works = |limit, is_import: bool| {
        let (source, loads) = (module.clone(), Rc::new(Cell::new(0)));
        let counter = loads.clone();
        let mut vm = Vm::new(Config {
            load_module: Some(Box::new(move |_| {
                counter.set(counter.get() + 1);
                Some(source.clone())
            })),
            ..config(limit)
        });
        let result = if is_import {
            let main = format!("{fill}\nimport \"module\" for v99\nv99.foo99(1)");
            vm.interpret("main", &main)
        } else {
            vm.interpret("main", fill)
                .and_then(|()| vm.interpret("module", &module))
        };
        assert!(loads.get() <= 1);
        match result {
            Ok(()) => true,
            Err(Error::Runtime(error)) if error.message == NO_MEMORY[1..] => false,
            Err(error) => panic!("{error}"),
        }
    };
    let least = |is_import| {
        let mut limits = (2_000_000..6_000_000).step_by(50_000);
        limits.find(|&limit| works(limit, is_import)).unwrap()
    };
    let (import, interpret) = (least(true), least(false));
    assert!(import <= interpret + 100_000, "{import}, {interpret}");
}

/// The names in calls from Rust count as well, so that freeing them does not make
/// the VM believe that it uses less than it does.
#[test]
fn names_in_calls_from_rust_are_counted() {
    let limit = 3_000_000;
    let before = LIVE.get();
    let mut vm = Vm::new(config(limit));
    vm.interpret(
        "main",
        "class A {}\nvar kept = []\nfor (i in 1..20000) kept.add([])",
    )
    .unwrap();
    let class: Handle = vm.variable("main", "A").unwrap().to().unwrap();
    for i in 0..20_000 {
        let name = format!("some_rather_long_name_of_a_method_number_{i}(_)");
        assert!(vm.invoke(&class, &*name, (1.0,)).is_err());
    }
    PEAK.set(LIVE.get());
    let result = vm.interpret("main", "while (true) kept.add([])");
    assert!(result.is_err());
    let peak = PEAK.get().wrapping_sub(before);
    let allowed = limit + limit / 28 + EXCESS;
    // Debug builds remember all places that ever had an object.
    if !cfg!(debug_assertions) {
        assert!(peak <= allowed, "{peak} bytes");
    }
}

/// There can be any number of names, one after the other.
#[test]
fn names_in_calls_from_rust_are_freed() {
    // Garbage alone is no reason to collect.
    let mut vm = Vm::new(Config {
        initial_heap_size: usize::MAX,
        min_heap_size: usize::MAX,
        ..Config::default()
    });
    vm.interpret("main", "class A {}").unwrap();
    let class: Handle = vm.variable("main", "A").unwrap().to().unwrap();
    for i in 0..100_000 {
        let error = vm.invoke(&class, &*format!("m{i}()"), ()).unwrap_err();
        assert!(error.to_string().contains("does not implement"), "{error}");
    }
}

/// A script that compiles code with ever new names of methods does not use them up.
#[test]
fn names_of_methods_are_freed() {
    let script = "import \"meta\" for Meta
        for (i in 1..200) {
          var code = \"\"
          for (j in 1..500) code = code + \"x.method%(i)_%(j)(1)\\n\"
          Meta.compile(\"Fn.new {|x|\\n%(code)}\")
        }
        class Last {\n static last_method(a) { a }\n}
        System.print(Last.last_method(1))";
    let limit = 4_000_000;
    let (outcomes, peak) = run(config(limit), [script, STILL_WORKS]);
    assert_eq!(outcomes, ["1", "1000"]);
    assert!(peak <= limit + EXCESS, "{peak} bytes");
}

#[test]
fn names_of_methods_in_use_are_not_freed() {
    let script = "import \"meta\" for Meta
        class A {
          construct new() {}
          early(a) { a + 1 }
          static make() { Fn.new {|x| x.onlyCalled(2) } }
        }
        var call = A.make()
        for (i in 1..150) {
          var code = \"\"
          for (j in 1..500) code = code + \"x.method%(i)_%(j)(1)\\n\"
          Meta.compile(\"Fn.new {|x|\\n%(code)}\")
          if (i % 50 == 0) System.gc()
        }
        class B is A {\n construct new() {}\n onlyCalled(b) { early(b) }\n}
        System.print(call.call(B.new()))
        System.print(Fiber.new { B.new().unknown(3) }.try())";
    let (outcomes, _) = run(config(4_000_000), [script, STILL_WORKS]);
    assert_eq!(outcomes, ["3 B does not implement 'unknown(_)'.", "1000"]);
}
