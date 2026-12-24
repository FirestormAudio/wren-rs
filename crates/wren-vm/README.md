# wren-vm

A VM for Wren in Rust, without unsafe code, that also works without the standard
library (`no_std` with `alloc`).

It is an experiment, and new. The C VM in `wren-core` is the default, and has been used
for years. Which one is faster depends on the script: on a 390 MHz Cortex-A9, this one
took 0.60 to 1.26 times as long as the C VM in nine
[benchmarks](https://github.com/FirestormAudio/wren-rs/tree/main/crates/wren-vm/benches/deluge).
Creating a VM took 1.50 times as long, and uses more memory. `wren --vm rust` of the
crate `wren-cli` runs scripts with this VM.

```rust
use wren_vm::prelude::*;

#[derive(WrenForeign)]
struct Counter {
    value: f64,
}

#[wren_methods]
impl Counter {
    #[wren(constructor)]
    fn new(value: f64) -> Self {
        Self { value }
    }

    #[wren(getter)]
    fn value(&self) -> f64 {
        self.value
    }

    #[wren]
    fn add(&mut self, amount: f64) {
        self.value += amount;
    }

    // With `&mut Vm`, a method can call Wren.
    #[wren]
    fn times(&self, vm: &mut Vm, body: Function) -> Result<(), Error> {
        for i in 0..self.value as u32 {
            vm.call(&body, (i,))?;
        }
        Ok(())
    }
}

fn main() -> Result<(), Error> {
    let bindings = Bindings::new().add::<Counter>();
    let mut vm = Vm::new(Config { bindings, ..Config::default() });
    vm.interpret("main", &Counter::to_wren())?;
    vm.interpret(
        "main",
        "var counter = Counter.new(2)
         counter.add(1)
         var seen = []
         counter.times {|i| seen.add(i) }
         var area = Fn.new {|width, height| width * height }",
    )?;

    // Rust can read variables, and call functions and methods.
    let seen: Vec<u32> = vm.variable("main", "seen")?.to()?;
    assert_eq!(seen, [0, 1, 2]);
    let area: Function = vm.variable("main", "area")?.to()?;
    assert_eq!(vm.call(&area, (3, 4.5))?.to::<f64>()?, 13.5);

    // Handles keep values alive.
    let list = vm.create(["a", "b"])?;
    vm.list_mut(&list)?.push("c")?;
    assert_eq!(vm.invoke(&list, "join(_)", (", ",))?.to::<&str>()?, "a, b, c");

    // Errors have a message and a stack trace.
    let error = vm.interpret("main", "counter.add(\"x\")").unwrap_err();
    assert_eq!(
        error.to_string(),
        "Argument 1 must be a number.\n[main line 1] in (script)"
    );
    Ok(())
}
```

- `Config` has callbacks for output and modules, data for foreign methods, and
  limits for memory and the depth of calls.
- A script can't cause a panic. After a panic in a foreign method that you catch, the
  VM can only be dropped.
- Bindings with these macros also work with the C VM, as long as no method has a
  `&Vm` or `&mut Vm` parameter, which is also needed for `Vm::state`.
  `wren = { package = "wren-vm", version = "0.5" }` picks this VM.
- Cargo features that are on by default: `macros`, and the modules `random` and `meta`.
- Cargo features that are off by default:
  - `budget`: `Vm::set_budget` limits how many calls and loop iterations scripts can make.
  - `debugger`: `Vm::attach_debugger` follows a program line by line, and shows its
    variables. Attach it before loading code, or set `Config::debug_info`.
  - `std`: `Config::with_files` loads modules from files, and `Random.new()` gives other
    numbers in each VM.
- On a device without a clock, set `Config::random_seed`. Otherwise `Random.new()` gives
  the same numbers each time.
