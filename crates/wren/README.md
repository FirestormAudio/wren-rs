# wren

**Unified Rust API for the Wren scripting language.**

This crate is a facade that combines the low-level VM (`wren-core`) with ergonomic proc macros (`wren-macros`) into a single, convenient API for embedding Wren in Rust applications.

## Features

- **All of Wren**: classes, fibers, closures, modules. The VM is the original one, written in C, and the compiler is written in Rust
- **Macros**: `#[derive(WrenForeign)]` and `#[wren_methods]` make Rust types available in Wren, and generate the Wren declarations for them
- **Slot API**: `WrenSlotApi` is like the C API of Wren, but reading a slot that has another type is an error instead of undefined behavior
- **Errors**: compile errors with positions, and runtime errors with stack traces

## Quick Start

Add to your `Cargo.toml`:

```toml
[dependencies]
wren = { git = "https://github.com/FirestormAudio/wren-rs.git" }
```

### Basic VM Usage

```rust
use wren::prelude::*;

fn main() {
    let mut vm = WrenVm::new(|text| print!("{text}"));
    vm.interpret("main", r#"System.print("Hello from Wren!")"#).unwrap();

    match vm.interpret("main", "1.foo") {
        Err(WrenError::Runtime(error)) => {
            assert_eq!(error.message, "Num does not implement 'foo'.");
        }
        other => panic!("{other:?}"),
    }
}
```

`WrenVm::with_files` also loads the modules that a script imports.

### Foreign Functions (Slot API)

```rust
use wren::prelude::*;

/// Slot 0 has the receiver and gets the result. The arguments follow it.
fn add(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    let sum = vm.get_slot_double(1)? + vm.get_slot_double(2)?;
    vm.set_slot_double(0, sum);
    Ok(())
}

fn main() {
    let mut methods = ForeignMethodRegistry::new();
    methods.register("main", "Math", true, "add(_,_)", ForeignMethodFn::Plain(add));

    let classes = ForeignClassRegistry::new();
    let mut vm = WrenVm::with_foreign(|text| print!("{text}"), None, None, methods, classes);
    vm.interpret("main", r#"
        class Math {
            foreign static add(a, b)
        }
        System.print(Math.add(1, 2))  // 3
    "#).unwrap();
}
```

### Foreign Functions (Proc-Macro Codegen)

```rust
use wren::prelude::*;

#[derive(WrenForeign)]
struct Counter { value: f64 }

#[wren_methods]
impl Counter {
    #[wren(constructor)]
    fn new(start: f64) -> Self { Counter { value: start } }

    #[wren]
    fn increment(&mut self, amount: f64) { self.value += amount; }

    #[wren(getter)]
    fn value(&self) -> f64 { self.value }
}

fn main() {
    let mut methods = ForeignMethodRegistry::new();
    let mut classes = ForeignClassRegistry::new();
    Counter::register(&mut classes, &mut methods);

    let mut vm = WrenVm::with_foreign(
        |text| print!("{text}"),
        None, None, methods, classes,
    );
    // Declares the class: foreign class Counter { ... }
    vm.interpret("main", &Counter::to_wren()).unwrap();
    vm.interpret("main", r#"
        var c = Counter.new(1)
        c.increment(5)
        System.print(c.value)  // 6
    "#).unwrap();
}
```

### Calling Wren

```rust
use wren::prelude::*;

fn main() -> Result<(), Error> {
    let mut vm = WrenVm::new(|text| print!("{text}"));
    vm.interpret("main", "var area = Fn.new {|width, height| width * height }")?;

    let area: Function = vm.variable("main", "area")?.to()?;
    let size: f64 = area.call(&mut vm, (3, 4.5))?.to()?;
    assert_eq!(size, 13.5);

    let list = vm.create(vec!["a", "b"])?;
    let text: String = list.invoke(&mut vm, "join(_)", (", ",))?.to()?;
    assert_eq!(text, "a, b");
    Ok(())
}
```

A foreign method can keep a `Function` or any other value as a `Handle`, to use it
after the method returned. The C VM can't be called while one runs.

## Limits

Scripts can only reach what you register or let them import. They are not limited
in time or memory though: a script can loop forever or allocate until the process
is killed. The VM is C code that was not written to run hostile bytecode or
scripts, so run those in a separate process. The experimental VM in Rust,
[`wren-vm`](../wren-vm), can limit both, and shares the macros with this crate.

Code can nest about a hundred closures or several hundred parentheses deep.
Beyond that, it is a compile error. Compiling needs up to 300 KB of stack in optimized builds.

## Examples

Run the examples to see Wren in action:

```sh
# Basic VM usage
cargo run --package wren --example hello_wren

# Foreign functions (manual C-style API)
cargo run --package wren --example foreign_example

# Foreign functions (proc-macro codegen)
cargo run --package wren --example foreign_codegen_example

# Multiple foreign classes
cargo run --package wren --example multiple_foreign_classes

# Fibers and concurrency
cargo run --package wren --example fiber_example

# Error handling patterns
cargo run --package wren --example error_handling
```

## License

MIT — see [LICENSE](../../LICENSE) for details.
