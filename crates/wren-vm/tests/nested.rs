//! Foreign methods that call Wren while Wren code waits for them, and what
//! scripts and programs can do wrong there.

#![cfg(feature = "macros")]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

use wren::prelude::*;
use wren::RuntimeError;

/// Calls whatever it gets.
#[derive(WrenForeign, Default)]
struct Rust {
    count: u32,
}

#[wren_methods]
impl Rust {
    #[wren(static)]
    fn call(vm: &mut Vm, body: Function) -> Result<Handle, Error> {
        vm.call(&body, ())?.to()
    }

    #[wren(static)]
    fn with(vm: &mut Vm, body: Function, value: Handle) -> Result<Handle, Error> {
        vm.call(&body, (value,))?.to()
    }

    /// Calls `this[signature]` with an argument.
    #[wren(static)]
    fn invoke(vm: &mut Vm, this: Handle, signature: &str, x: Handle) -> Result<Handle, Error> {
        if signature.contains('_') {
            vm.invoke(&this, signature, (x,))?.to()
        } else {
            vm.invoke(&this, signature, ())?.to()
        }
    }

    /// The error of a call.
    #[wren(static)]
    fn error(vm: &mut Vm, body: Function) -> String {
        match vm.call(&body, ()) {
            Ok(value) => format!("no error but {value:?}"),
            Err(error) => error.to_string(),
        }
    }

    #[wren(static)]
    fn fail(message: &str) -> Result<(), Error> {
        Err(message.into())
    }

    #[wren(static)]
    fn panic() {
        panic!("on purpose");
    }

    /// Runs code in a module while the script waits.
    #[wren(static)]
    fn interpret(vm: &mut Vm, module: &str, source: &str) -> Result<(), Error> {
        vm.interpret(module, source)
    }

    #[wren(getter)]
    fn count(&self) -> u32 {
        self.count
    }

    /// Borrows the object mutably while it calls the function.
    #[wren]
    fn change(&mut self, vm: &mut Vm, body: Function) -> Result<(), Error> {
        self.count += 1;
        vm.call(&body, (self.count,))?;
        self.count += 1;
        Ok(())
    }

    #[wren]
    fn read(&self, vm: &mut Vm, body: Function) -> Result<u32, Error> {
        vm.call(&body, ())?;
        Ok(self.count)
    }

    #[wren]
    fn both(&mut self, other: &Rust) -> u32 {
        self.count + other.count
    }

    #[wren(static)]
    fn text(vm: &mut Vm, text: &str, body: Function) -> Result<String, Error> {
        let result = vm.call(&body, (text,))?.to::<String>()?;
        Ok(format!("{text} {result}"))
    }

    #[wren(static)]
    fn swap(vm: &mut Vm) {
        let mut other = Vm::new(Config::default());
        std::mem::swap(vm, &mut other);
    }
}

struct Test {
    vm: Vm,
    output: Rc<RefCell<String>>,
}

impl Test {
    fn with(config: Config) -> Self {
        let output = Rc::new(RefCell::new(String::new()));
        let out = output.clone();
        let mut vm = Vm::new(Config {
            write: Box::new(move |text| out.borrow_mut().push_str(str::from_utf8(text).unwrap())),
            bindings: Bindings::new().add::<Rust>(),
            ..config
        });
        vm.interpret("main", &Rust::to_wren()).unwrap();
        Self { vm, output }
    }

    /// Collects garbage at every safe point.
    fn new() -> Self {
        Self::with(Config {
            initial_heap_size: 0,
            min_heap_size: 0,
            heap_growth_percent: 0,
            ..Config::default()
        })
    }

    fn try_run(&mut self, source: &str) -> Result<String, Error> {
        let result = self.vm.interpret("main", source);
        let output = self.output.take();
        result.map(|()| output)
    }

    fn run(&mut self, source: &str) -> String {
        self.try_run(source).unwrap()
    }

    /// The error that ends the script.
    fn fail(&mut self, source: &str) -> RuntimeError {
        match self.try_run(source) {
            Err(Error::Runtime(error)) => error,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_method_calls_functions_and_methods() {
    let mut test = Test::new();
    let output = test.run(
        "var x = \"a\"
System.print(Rust.call { x + \"b\" })
System.print(Rust.with(Fn.new {|y| x = x + y }, \"c\") + x)
System.print(Rust.invoke([1, 2], \"add(_)\", 3))
System.print(Rust.invoke(\"abc\", \"count\", null))
System.print(Rust.text(\"one\", Fn.new {|text| text + \"!\" }))
System.print(Rust.call { Rust.call { Rust.call { x } } })
class Foo {
  construct new() { _list = [] }
  add(x) { Rust.call { _list.add(x) } }
  list { _list }
}
var foo = Foo.new()
for (i in 1..3) Rust.invoke(foo, \"add(_)\", \"%(i)\")
System.print(foo.list)
",
    );
    assert_eq!(output, "ab\nacac\n3\n3\none one!\nac\n[1, 2, 3]\n");
}

#[test]
fn variables_are_shared_with_functions_that_wait() {
    let mut test = Test::new();
    let output = test.run(
        "var log = []
var outer
outer = Fn.new {|n|
  var local = \"%(n)\"
  var keep = Fn.new { local }
  if (n > 0) {
    Rust.call {
      local = local + \"<\"
      outer.call(n - 1)
      local = local + \">\"
      for (i in 1..20) [i, \"%(i)\"]
    }
  }
  log.add(local + keep.call())
}
outer.call(6)
System.print(log)",
    );
    let expected: Vec<_> = (0..=6)
        .map(|n| {
            if n == 0 {
                "00".into()
            } else {
                format!("{n}<>{n}<>")
            }
        })
        .collect();
    assert_eq!(output, format!("[{}]\n", expected.join(", ")));
}

#[test]
fn many_slots_and_collections_during_calls() {
    let mut test = Test::new();
    // The functions have more slots than are copied when a fiber is suspended.
    let locals: Vec<_> = (0..100)
        .map(|i| format!("var v{i} = \"%(n){i}\"\n"))
        .collect();
    let locals = locals.concat();
    let sum: Vec<_> = (0..100).map(|i| format!("v{i}")).collect();
    let output = test.run(&format!(
        "var f\nf = Fn.new {{|n|
{locals}
if (n > 0) Rust.call {{ f.call(n - 1) }}
System.gc()
return [{}].join(\"\").count
}}
System.print(f.call(5))",
        sum.join(", ")
    ));
    assert_eq!(output, "290\n");
}

#[test]
fn an_error_passes_through_rust_with_both_traces() {
    let mut test = Test::new();
    let error = test.fail(
        "var Inner = Fn.new {
  Fiber.abort(\"no\")
}
class Foo {
  static bar() {
    Rust.call(Inner)
  }
}
Rust.call {
  Foo.bar()
}",
    );
    assert_eq!(
        error.to_string(),
        "no
[main line 2] in <block>
[main line 6] in bar()
[main line 10] in <block>
[main line 11] in (script)"
    );
    // Another error doesn't get the frames of one that was caught.
    let error = test.fail(
        "Fiber.new { Rust.call { Fiber.abort(\"caught\") } }.try()
Rust.error { Fiber.abort(\"returned\") }
Fiber.abort(\"other\")",
    );
    assert_eq!(error.to_string(), "other\n[main line 3] in (script)");
}

#[test]
fn errors_can_be_caught_at_each_depth() {
    for depth in 0..5 {
        for caught in 0..=depth {
            let mut test = Test::new();
            let output = test.run(&format!(
                "var f\nf = Fn.new {{|n|
  if (n == {depth}) Rust.fail(\"error %(n)\")
  if (n != {caught}) return Rust.call {{ f.call(n + 1) }} + 1
  var error = Fiber.new {{ Rust.call {{ f.call(n + 1) }} }}.try()
  System.print(\"%(n) %(error)\")
  return 0
}}
if ({depth} == {caught}) {{
  System.print(\"%({depth}) \" + Fiber.new {{ f.call(0) }}.try())
}} else {{
  System.print(f.call(0))
}}"
            ));
            let expected = if depth == caught {
                format!("{caught} error {depth}\n")
            } else {
                format!("{caught} error {depth}\n{caught}\n")
            };
            assert_eq!(output, expected, "{depth} {caught}");
        }
    }
}

#[test]
fn rust_can_handle_the_error() {
    let mut test = Test::new();
    let output = test.run(
        "System.print(Rust.error { Fiber.abort(\"no\") })
System.print(Rust.error { Fiber.abort([1]) })
System.print(Rust.error { Fiber.yield(1) })
System.print(Rust.error { Fiber.suspend() })
System.print(Rust.error { Rust.error(null) })
System.print(Rust.error {|a, b| a })
System.print(Rust.error { null.foo })
System.print(Rust.error { \"fine\" })",
    );
    assert_eq!(
        output,
        "no\n[main line 1] in <block>
[error object]\n[main line 2] in <block>
The function yielded instead of returning.
The function yielded instead of returning.
Argument 1 must be a function.\n[main line 5] in <block>
Function expects more arguments.
Null does not implement 'foo'.\n[main line 7] in <block>
no error but \"fine\"\n"
    );
}

#[test]
fn no_fiber_can_continue_one_that_waits_for_rust() {
    let mut test = Test::new();
    test.run("var main = Fiber.current\nvar error = Fn.new {|f| Rust.error(f).split(\"\n\")[0] }");
    for (body, expected) in [
        ("main.call()", "Cannot call root fiber."),
        ("main.try()", "Cannot call root fiber."),
        (
            "main.transfer()",
            "Cannot transfer to a fiber that waits for a foreign method.",
        ),
        (
            // This raises its own error, whatever happens.
            "main.transferError(\"x\")",
            "x",
        ),
        (
            "Fiber.new { main.transfer(1) }.call()",
            "Cannot transfer to a fiber that waits for a foreign method.",
        ),
    ] {
        let source = format!("main = Fiber.current\nSystem.print(error.call {{ {body} }})");
        assert_eq!(test.run(&source), format!("{expected}\n"), "{body}");
    }
    let output = test.run(
        "var fiber\nfiber = Fiber.new {
  System.print(error.call { fiber.call() })
  System.print(error.call { fiber.transfer() })
  Fiber.yield(1)
  2
}
System.print(fiber.call())
System.print(fiber.call())
fiber = Fiber.new { Rust.call { fiber.isDone } }
System.print(fiber.call())",
    );
    let waits = "Cannot transfer to a fiber that waits for a foreign method.";
    assert_eq!(
        output,
        format!("Fiber has already been called.\n{waits}\n1\nnull\nfalse\n")
    );
}

/// The function transfers to a fiber that calls the waiting one. So the rest of the
/// script runs during the call, and then nothing is left to return to.
#[test]
fn a_script_can_end_during_a_call() {
    let mut test = Test::new();
    let result = test.vm.interpret(
        "main",
        "var fiber
fiber = Fiber.new {
  Fiber.new {
    System.print(Rust.error { fiber.transfer() })
  }.call()
}
fiber.call()
System.print(\"end\")",
    );
    let error = result.unwrap_err().to_string();
    assert!(
        error.starts_with("Cannot return to a finished fiber."),
        "{error}"
    );
    assert_eq!(
        test.output.take(),
        "end\nThe function yielded instead of returning.\n"
    );
    assert_eq!(test.run("System.print(1)"), "1\n");
}

#[test]
fn a_fiber_can_not_return_to_one_that_waits_for_rust() {
    let mut test = Test::new();
    let output = test.run(
        "var fiber
var main = Fiber.current
fiber = Fiber.new {
  main.transfer()
  ACTION
}
fiber.call()
System.print(Rust.error { fiber.transfer() })
System.print(Rust.call { 1 })"
            .replace("ACTION", "Fiber.yield()")
            .as_str(),
    );
    let error = "Cannot return to a fiber that waits for a foreign method.";
    assert_eq!(output, format!("{error}\n[main line 5] in <block>\n1\n"));

    let mut test = Test::new();
    let error = test.fail(
        "var main = Fiber.current
var fiber = Fiber.new { main.transfer() }
fiber.call()
Rust.call { fiber.transfer() }",
    );
    assert!(
        error.message.starts_with("Cannot return to a fiber"),
        "{error}"
    );
}

#[test]
fn fibers_work_inside_of_calls() {
    let mut test = Test::new();
    let output = test.run(
        "var numbers = Fiber.new { for (i in 1..4) Fiber.yield(Rust.call { i * 10 }) }
System.print(numbers.call())
System.print(Rust.call { numbers.call() })
System.print(Rust.call { Rust.call { numbers.call() } })
// This one ends in another fiber than the one of the call.
var other = Fiber.new { 5 }
System.print(Rust.error { other.transfer() })
System.print(numbers.call())
System.print(numbers.call())
System.print(numbers.isDone)",
    );
    assert_eq!(
        output,
        "10\n20\n30\nThe function yielded instead of returning.\n40\nnull\ntrue\n"
    );
}

#[test]
fn an_object_in_use_is_an_error() {
    let mut test = Test::new();
    test.run("var r = Rust.new()\nvar s = Rust.new()");
    let mut check = |expression: &str, expected: &str| {
        let source = format!("System.print(Fiber.new {{ {expression} }}.try())");
        assert_eq!(test.run(&source), format!("{expected}\n"), "{expression}");
    };
    let in_use = "Rust is already in use.";
    check("r.change {|n| r.count }", in_use);
    check("r.change {|n| r.read {} }", in_use);
    check("r.change {|n| r.change {|n| 1 } }", in_use);
    check("r.change {|n| s.both(r) }", in_use);
    check("r.both(r)", in_use);
    check("r.read { r.change {|n| 1 } }", in_use);
    // It is free again after errors. Each `change` that failed counted once.
    check("r.read { r.read { r.count } }", "4");
    check(
        "[r.change {|n| s.change {|m| s.toString } }, r.count][1]",
        "6",
    );
    check("s.both(r)", "8");
}

#[test]
fn code_of_a_module_can_run_during_a_call() {
    let mut test = Test::new();
    let output = test.run(
        "Rust.interpret(\"other\", \"var X = 1\nSystem.print(X)\")
Rust.interpret(\"main\", \"System.print(3)\")
System.print(Fiber.new { Rust.interpret(\"bad\", \"Fiber.abort(\\\"no\\\")\") }.try())
System.print(Fiber.new { Rust.interpret(\"worse\", \"1 +\") }.try() != null)
import \"other\" for X
System.print(X)",
    );
    assert_eq!(output, "1\n3\nno\ntrue\n1\n");
}

#[test]
fn endless_recursion_through_rust_is_an_error() {
    let mut test = Test::with(Config::default());
    let source =
        "var depth = 0\nvar f\nf = Fn.new {\n depth = depth + 1\n Rust.call(f)\n}\nf.call()";
    let error = test.fail(source);
    assert_eq!(error.message, "Stack overflow.");
    let depth: usize = test.vm.variable("main", "depth").unwrap().to().unwrap();
    assert_eq!(depth, Config::default().max_nested_calls + 1);
    assert_eq!(test.run("System.print(Rust.call { 1 })"), "1\n");
}

/// Even without optimizations. Those of the test threads are larger.
#[test]
fn nested_calls_fit_on_a_small_stack() {
    let thread = std::thread::Builder::new().stack_size(1_500_000);
    let source = "var f = null\nf = Fn.new { Rust.call(f) }\nf.call()";
    let run = move || Test::with(Config::default()).fail(source).message;
    let message = thread.spawn(run).unwrap().join().unwrap();
    assert_eq!(message, "Stack overflow.");
}

#[test]
fn nested_calls_can_be_forbidden() {
    let mut test = Test::with(Config {
        max_nested_calls: 0,
        ..Config::default()
    });
    assert_eq!(test.fail("Rust.call { 1 }").message, "Stack overflow.");
}

#[test]
fn a_panic_leaves_the_vm_unusable_but_safe() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut results = Vec::new();
    for depth in 0..4 {
        for call in ["Rust.panic()", "Rust.swap()"] {
            let mut test = Test::new();
            let handle = test.vm.create("text").unwrap();
            let source = format!(
                "{}{call}{}",
                "Rust.call { ".repeat(depth),
                " }".repeat(depth)
            );
            let mut attempt = |source: &str| {
                let run = || test.vm.interpret("main", source).is_ok();
                let panic = catch_unwind(AssertUnwindSafe(run)).err();
                panic.map(|panic| {
                    let text = panic.downcast_ref::<String>().map(String::as_str);
                    text.or(panic.downcast_ref::<&str>().copied())
                        .unwrap()
                        .to_string()
                })
            };
            results.push((attempt(&source), attempt("1")));
            drop(test);
            drop(handle);
        }
    }
    std::panic::set_hook(hook);
    for results in results.chunks(2) {
        let after = "a VM can't be used again after a panic in it";
        assert_eq!(results[0], (Some("on purpose".into()), Some(after.into())));
        let swapped = "a foreign method swapped the VM that called it with another one";
        assert_eq!(results[1].0.as_deref(), Some(swapped));
    }
}

/// Neither the foreign method nor the VM it got notices.
#[test]
fn a_method_can_use_another_vm() {
    let inner = Rc::new(RefCell::new(Test::new().vm));
    let calls = Rc::new(Cell::new(0));
    let (other, count) = (inner.clone(), calls.clone());
    let mut bindings = Bindings::new();
    bindings
        .class("main", "Other")
        .static_method("run(_)", move |call| {
            let result = other.borrow_mut().interpret("main", call.arg(1)?);
            count.set(count.get() + 1);
            result?;
            call.returns(count.get())
        });
    let mut vm = Vm::new(Config {
        bindings,
        ..Config::default()
    });
    vm.interpret(
        "main",
        "foreign class Other {\nforeign static run(source)\n}",
    )
    .unwrap();
    vm.interpret("main", "Other.run(\"Rust.call { 1 }\")")
        .unwrap();
    let error = vm
        .interpret("main", "\nOther.run(\"Fiber.abort(1)\")")
        .unwrap_err();
    assert!(error.to_string().starts_with("[error object]\n"), "{error}");
    assert_eq!(calls.get(), 2);
}

/// Such calls use other instructions.
#[test]
fn foreign_methods_can_be_called_from_functions_with_many_variables() {
    let mut test = Test::new();
    let locals: Vec<_> = (0..252).map(|i| format!("var v{i} = {i}\n")).collect();
    let locals = locals.concat();
    let output = test.run(&format!(
        "class Text {{
  static +(other) {{ Rust.with(Fn.new {{|x| x + 1 }}, other) }}
}}
var r = Rust.new()
Fn.new {{
{locals}
System.print([v1, v2, v3, v4, [v5, [v6, Rust.text(\"a\", Fn.new {{|x| x + \"b\" }})]]])
System.print([v1, v2, v3, v4, [v5, [v6, r.both(Rust.new()), r.count]]])
System.print([v1, v2, v3, v4, [v5, [v6, r.both(Rust.new()), Text + v251]]])
var error = Fiber.new {{ [v1, v2, v3, v4, [v5, r.both(1)]] }}.try()
System.print([v1, v2, v3, v4, [v5, [v6, error]]])
}}.call()"
    ));
    assert_eq!(
        output,
        "[1, 2, 3, 4, [5, [6, a ab]]]
[1, 2, 3, 4, [5, [6, 0, 0]]]
[1, 2, 3, 4, [5, [6, 0, 252]]]
[1, 2, 3, 4, [5, [6, Argument 1 must be a Rust.]]]\n"
    );
}

/// Rust calls all methods of all kinds of values with all kinds of arguments.
#[test]
fn no_method_that_rust_calls_causes_a_panic() {
    let signatures = [
        "call()",
        "call(_)",
        "call(_,_)",
        "try()",
        "try(_)",
        "transfer()",
        "transfer(_)",
        "transferError(_)",
        "isDone",
        "error",
        "yield()",
        "yield(_)",
        "suspend()",
        "abort(_)",
        "current",
        "new(_)",
        "new()",
        "new(_,_)",
        "+(_)",
        "-",
        "-(_)",
        "[_]",
        "[_]=(_)",
        "..(_)",
        "==(_)",
        "!",
        "is(_)",
        "toString",
        "name",
        "supertype",
        "type",
        "count",
        "add(_)",
        "insert(_,_)",
        "removeAt(_)",
        "remove(_)",
        "indexOf(_)",
        "swap(_,_)",
        "clear()",
        "iterate(_)",
        "iteratorValue(_)",
        "iterateByte_(_)",
        "byteAt_(_)",
        "codePointAt_(_)",
        "fromCodePoint(_)",
        "fromByte(_)",
        "fromString(_)",
        "filled(_,_)",
        "containsKey(_)",
        "keys",
        "values",
        "map(_)",
        "where(_)",
        "reduce(_,_)",
        "each(_)",
        "join(_)",
        "join()",
        "toList",
        "split(_)",
        "replace(_,_)",
        "trim()",
        "*(_)",
        "&(_)",
        "<<(_)",
        "sqrt",
        "min(_)",
        "print(_)",
        "gc()",
        "clock",
        "arity",
        "min",
        "from",
        "isInclusive",
        "addCore_(_,_)",
        "writeString_(_)",
        "change(_)",
        "read(_)",
        "both(_)",
        "text(_,_)",
        "invoke(_,_,_)",
        "error(_)",
        "with(_,_)",
        "interpret(_,_)",
        "keyIteratorValue_(_)",
        "",
        "(",
        "_",
        "a(_,_",
        "a(_,_,_,_,_,_,_,_)",
    ];
    let mut test = Test::with(Config::default());
    test.run(
        "var Values\nclass Foo {\nconstruct new() { _a = 1 }\ncall(x) { x }\nadd(x) { Fiber.yield(x) }\n}",
    );
    let expressions = [
        "null",
        "true",
        "1.5",
        "-1",
        "0/0",
        "\"text\"",
        "\"\"",
        "[1, [2]]",
        "{1: 2}",
        "1..3",
        "Fn.new { 1 }",
        "Fn.new {|a, b| Fiber.yield(a) }",
        "Fiber.new {|x| Fiber.yield(x) }",
        "Fiber.new { Fiber.abort(1) }",
        "Fiber.current",
        "Foo.new()",
        "Foo",
        "Rust.new()",
        "Rust",
        "Fiber",
        "List",
        "Num",
        "String",
        "System",
        "Object",
        "Class",
        "Map",
        "[].where {|x| x }",
    ];
    for expression in expressions {
        for signature in signatures {
            for argument in expressions {
                let list = format!("var values = [{expression}, {argument}]")
                    .replace("var values", "Values");
                test.vm.interpret("main", &list).unwrap();
                let values: Vec<Handle> = test.vm.variable("main", "Values").unwrap().to().unwrap();
                let (this, x) = (&values[0], &values[1]);
                let vm = &mut test.vm;
                let _ = match signature.matches('_').count() {
                    0 => vm.invoke(this, signature, ()).map(drop),
                    1 => vm.invoke(this, signature, (x,)).map(drop),
                    2 => vm.invoke(this, signature, (x, x)).map(drop),
                    _ => vm.invoke(this, signature, (x, x, x)).map(drop),
                };
            }
        }
    }
    test.output.take();
    assert_eq!(test.run("System.print(Rust.call { 1 })"), "1\n");
}

/// How much of the thread's stack each nested call needs. Run it with
/// `--ignored --nocapture`, with and without `--release`.
#[test]
#[ignore = "a measurement"]
fn measure_native_stack() {
    let addresses = Rc::new(RefCell::new(Vec::new()));
    let seen = addresses.clone();
    let mut bindings = Bindings::new().add::<Rust>();
    bindings
        .class("main", "Stack")
        .static_method("mark()", move |call| {
            let local = 0u8;
            seen.borrow_mut()
                .push(std::hint::black_box(&raw const local).addr());
            call.returns(())
        });
    let mut vm = Vm::new(Config {
        bindings,
        ..Config::default()
    });
    let source = "foreign class Stack {\nforeign static mark()\n}
var f
f = Fn.new {|n|
  Stack.mark()
  if (n > 0) Rust.with(f, n - 1)
}
f.call(8)";
    vm.interpret("main", &Rust::to_wren()).unwrap();
    vm.interpret("main", source).unwrap();
    let addresses = addresses.borrow();
    println!("{} bytes", addresses[3] - addresses[4]);
}
