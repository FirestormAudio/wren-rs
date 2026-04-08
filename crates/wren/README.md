# wren

**Unified Rust API for the Wren scripting language.**

This crate is a facade that combines the low-level VM (`wren-core`) with ergonomic proc macros (`wren-macros`) into a single, convenient API for embedding Wren in Rust applications.

## Features

- **Complete VM**: Full Wren language support — classes, fibers, closures, GC
- **C-style FFI API**: Low-level slot-based API compatible with the original Wren C API
- **Rust-Idiomatic Traits**: `WrenForeign`, `ToSlot`, `FromSlot`, `TypedSlot` for type-safe FFI
- **Proc Macros**: `#[derive(WrenForeign)]`, `#[wren_methods]` with automatic code generation
- **Type-Safe Conversions**: Automatic argument extraction and return value handling
- **Method Registry**: `ForeignMethodRegistry` and `ForeignClassRegistry` for clean bindings
- **Garbage Collection**: Automatic memory management with finalizer support
- **Auto-Generated Wren Declarations**: Call `to_wren()` on foreign types to generate Wren class code

## Quick Start

Add to your `Cargo.toml`:

```toml
[dependencies]
wren = { git = "https://github.com/wren-lang/wren.git" }
```

### Basic VM Usage

```rust
use wren::prelude::*;

fn main() {
    let config = WrenConfig::default();
    let vm = WrenVm::new(config);

    vm.interpret("main", r#"
        System.print("Hello from Wren!")
    "#).unwrap();
}
```

### Foreign Functions (Manual C-style API)

```rust
use wren::prelude::*;
use wren::{WrenResult, WrenError, ForeignMethodFn};

#[derive(Default)]
struct Counter {
    value: f64,
}

impl WrenForeign for Counter {
    fn allocate(_vm: &dyn WrenSlotApi) -> WrenResult<Self> {
        Ok(Counter { value: 0.0 })
    }
}

fn counter_increment(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    unsafe {
        let counter_ptr = vm.get_slot_foreign(0);
        let counter = &mut *(counter_ptr as *mut Counter);
        let amount = f64::from_slot(vm, 1)?;
        counter.value += amount;
    }
    Ok(())
}

fn main() {
    let mut registry = ForeignMethodRegistry::new();
    registry.register("main", "Counter", false, "increment(_)",
        ForeignMethodFn::Plain(counter_increment));

    // Configure VM with the registry and run scripts...
}
```

### Foreign Functions (Proc-Macro Codegen)

```rust
use wren::prelude::*;
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct Counter {
    #[wren(getter)]
    value: f64,
}

#[wren_methods]
impl Counter {
    #[wren]
    fn increment(&mut self, amount: f64) {
        self.value += amount;
    }

    #[wren]
    fn reset(&mut self) {
        self.value = 0.0;
    }
}

fn main() {
    let mut class_registry = ForeignClassRegistry::new();
    let mut method_registry = ForeignMethodRegistry::new();
    Counter::register(&mut class_registry, &mut method_registry);

    let config = WrenConfig::builder()
        .bind_foreign_method_registry(method_registry)
        .bind_foreign_class_registry(class_registry)
        .build();

    let vm = WrenVm::new(config);

    // Auto-generate the Wren class declaration
    let wren_code = Counter::to_wren();

    let script = format!(r#"
        {}
        var c = Counter.new()
        c.increment(5)
        System.print(c.value)  // 5
    "#, wren_code);

    vm.interpret("main", &script).unwrap();
}
```

## Architecture

This crate re-exports:
- **`wren-core`** — Core VM implementation (`no_std` compatible)
- **`wren-macros`** — Proc macros for ergonomic FFI

### Prelude

Use the prelude for convenient imports:

```rust
use wren::prelude::*;
```

This imports: `WrenVm`, `WrenConfig`, `WrenType`, `Value`, `WrenForeign`,
`FromSlot`, `ToSlot`, `TypedSlot`, `ForeignMethodRegistry`, `ForeignClassRegistry`,
`ForeignMethodFn`, `ForeignClassMethods`, and the proc macros.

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
