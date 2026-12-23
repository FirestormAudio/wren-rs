//! Random programs whose functions are called by Rust, and by a class in Wren that
//! does the same with fibers. Both must behave alike.
//!
//! `RANDOM_CALLS=100000` runs that many programs, and `RANDOM_SEED` is the first.

#![cfg(feature = "macros")]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

use std::cell::RefCell;
use std::env;
use std::fmt::Write;
use std::rc::Rc;

use wren::prelude::*;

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

    #[wren]
    fn change(&mut self, vm: &mut Vm, body: Function) -> Result<u32, Error> {
        self.count += 1;
        vm.call(&body, ())?;
        self.count += 1;
        Ok(self.count)
    }

    #[wren]
    fn read(&self, vm: &mut Vm, body: Function) -> Result<u32, Error> {
        vm.call(&body, ())?;
        Ok(self.count)
    }

    #[wren(getter)]
    fn count(&self) -> u32 {
        self.count
    }
}

/// The same in Wren.
const MODEL: &str = r#"
class Rust {
  construct new() {
    _count = 0
    _readers = 0
    _changes = false
  }
  static call(f) {
    var fiber = Fiber.new(f)
    var result = fiber.call()
    if (!fiber.isDone) Fiber.abort("The function yielded instead of returning.")
    return result
  }
  run_(f) {
    var fiber = Fiber.new(f)
    fiber.try()
    if (fiber.error) return fiber.error
    if (!fiber.isDone) return "The function yielded instead of returning."
  }
  change(f) {
    if (_changes || _readers > 0) Fiber.abort("Rust is already in use.")
    _changes = true
    _count = _count + 1
    var error = run_(f)
    _changes = false
    if (error) Fiber.abort(error)
    _count = _count + 1
    return _count
  }
  read(f) {
    if (_changes) Fiber.abort("Rust is already in use.")
    _readers = _readers + 1
    var error = run_(f)
    _readers = _readers - 1
    if (error) Fiber.abort(error)
    return _count
  }
  count {
    if (_changes) Fiber.abort("Rust is already in use.")
    return _count
  }
}
"#;

struct Generator {
    random: u64,
    code: String,
    functions: u64,
    names: u32,
}

impl Generator {
    fn below(&mut self, end: u64) -> u64 {
        // SplitMix64
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.random;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (x ^ (x >> 31)) % end
    }

    /// Functions only call those with higher numbers, so that all programs end.
    fn program(mut self) -> String {
        self.code += "var o = Rust.new()\nvar p = Rust.new()\n";
        for function in (0..self.functions).rev() {
            let _ = writeln!(self.code, "var F{function} = Fn.new {{|x|");
            self.code += "var a = x\nvar b = \"b\"\n";
            self.block(function, 3);
            self.code += "return [a, b]\n}\n";
        }
        self.code += "System.print(F0.call(0))\n";
        self.code
    }

    fn block(&mut self, function: u64, depth: u64) {
        for _ in 0..=self.below(4) {
            self.statement(function, depth);
        }
    }

    fn within(&mut self, before: &str, function: u64, depth: u64, after: &str) {
        self.code += before;
        self.block(function, depth - 1);
        self.code += after;
    }

    fn statement(&mut self, function: u64, depth: u64) {
        let choice = if depth == 0 {
            self.below(8)
        } else {
            self.below(20)
        };
        let number = self.below(100);
        let object = ["o", "p"][self.below(2) as usize];
        self.names += 1;
        let name = self.names;
        let callee = function + 1 + self.below(3);
        let _ = match choice {
            0 => writeln!(self.code, "System.print(a)"),
            1 => writeln!(self.code, "System.print(b)"),
            2 => writeln!(self.code, "a = {number}"),
            3 => writeln!(self.code, "b = b + \"{number}\"\nif (b.count > 9) b = \"\""),
            4 => writeln!(
                self.code,
                "if (a is Num && a % 3 == 0) Fiber.abort(\"error {number}\")"
            ),
            5 => writeln!(
                self.code,
                "if (a is Num && a % 5 == 0) System.print(Fiber.yield({number}))"
            ),
            6 => writeln!(self.code, "System.print({object}.count)"),
            7 => writeln!(self.code, "for (i in 1..3) [i, \"%(b)%(i)\"]"),
            8 if callee < self.functions => writeln!(self.code, "a = F{callee}.call(a)"),
            9 | 10 if callee < self.functions => {
                writeln!(self.code, "a = Rust.call {{ F{callee}.call(a) }}")
            }
            8..=12 => return self.within("a = Rust.call {\n", function, depth, "return a\n}\n"),
            13 | 14 => {
                self.within(
                    &format!("a = {object}.change {{\n"),
                    function,
                    depth,
                    "b = \"c\"\n}\n",
                );
                Ok(())
            }
            15 => {
                self.within(
                    &format!("a = {object}.read {{\n"),
                    function,
                    depth,
                    "b = \"r\"\n}\n",
                );
                Ok(())
            }
            16 | 17 => {
                let after = "a = 1\n}.try())\n";
                return self.within("System.print(Fiber.new {\n", function, depth, after);
            }
            _ => {
                let before = format!("var g{name} = Fiber.new {{\n");
                self.within(&before, function, depth, "Fiber.yield(a)\n");
                self.within("", function, depth, "}\n");
                writeln!(
                    self.code,
                    "for (i in 0..2) if (!g{name}.isDone) System.print(g{name}.call(i))"
                )
            }
        };
    }
}

/// What a program prints, and the message of the error that ends it.
fn run(class: &str, source: &str, collect_always: bool) -> (String, Option<String>) {
    let output = Rc::new(RefCell::new(String::new()));
    let out = output.clone();
    let mut config = Config {
        write: Box::new(move |text| out.borrow_mut().push_str(str::from_utf8(text).unwrap())),
        bindings: Bindings::new().add::<Rust>(),
        max_nested_calls: 1000,
        ..Config::default()
    };
    if collect_always {
        config.initial_heap_size = 0;
        config.min_heap_size = 0;
        config.heap_growth_percent = 0;
    }
    let mut vm = Vm::new(config);
    vm.interpret("main", class).unwrap();
    let error = vm.interpret("main", source).err().map(|error| match error {
        Error::Runtime(error) => error.message,
        other => panic!("{other}\n{source}"),
    });
    // The VM is not confused.
    vm.interpret(
        "main",
        "o = null\nSystem.gc()\nSystem.print(Rust.call { 7 })",
    )
    .unwrap();
    let output = output.take();
    assert!(output.ends_with("7\n"), "{source}");
    (output, error)
}

#[test]
fn rust_and_wren_call_functions_alike() {
    let number = |name| env::var(name).ok().and_then(|value| value.parse().ok());
    let first = number("RANDOM_SEED").unwrap_or(0);
    let count = number("RANDOM_CALLS").unwrap_or(100);
    let (mut errors, mut in_use, mut yielded) = (0, 0, 0);
    for seed in first..first + count {
        let generator = Generator {
            random: seed,
            code: String::new(),
            functions: 6,
            names: 0,
        };
        let source = generator.program();
        let expected = run(MODEL, &source, false);
        let class = Rust::to_wren();
        assert_eq!(
            run(&class, &source, false),
            expected,
            "seed {seed}\n{source}"
        );
        assert_eq!(
            run(&class, &source, true),
            expected,
            "seed {seed}\n{source}"
        );
        errors += u64::from(expected.1.is_some());
        in_use += u64::from(expected.0.contains("already in use"));
        yielded += u64::from(expected.0.contains("yielded instead"));
    }
    println!("{count} programs, {errors} failed, {in_use} in use, {yielded} yielded");
    assert!(count < 100 || (errors > 0 && in_use > 0 && yielded > 0));
}
