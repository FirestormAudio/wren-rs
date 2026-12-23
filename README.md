# Wren

**A compiler, embedding APIs, and tools for the [Wren](http://wren.io/) scripting language, in Rust.**

[![CI](https://github.com/FirestormAudio/wren-rs/actions/workflows/rust.yml/badge.svg)](https://github.com/FirestormAudio/wren-rs/actions/workflows/rust.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org/)

Think Smalltalk in a Lua-sized package with a dash of Erlang and wrapped up in
a familiar, modern [syntax](http://wren.io/syntax.html).

```dart
System.print("Hello, world!")

class Wren {
  flyTo(city) {
    System.print("Flying to %(city)")
  }
}

var adjectives = Fiber.new {
  ["small", "clean", "fast"].each {|word| Fiber.yield(word) }
}

while (!adjectives.isDone) System.print(adjectives.call())
```

* **Wren is small.** The VM implementation is clean and well-organized across
    focused modules.

* **Wren is fast.** A single-pass compiler to tight bytecode helps Wren
    [compete with other dynamic
    languages](http://wren.io/performance.html).

* **Wren is class-based.** There are lots of scripting languages out there,
    but many have unusual or non-existent object models. Wren places
    [classes](http://wren.io/classes.html) front and center.

* **Wren is concurrent.** Lightweight [fibers](http://wren.io/concurrency.html)
    are core to the execution model and let you organize your program into an
    army of communicating coroutines.

* **Wren is embeddable.** Wren is intended for embedding in applications.
    It has no dependencies and a small standard library.

> **Note:** The compiler is written in Rust. Its bytecode runs on the C VM of
> [wren-lang/wren](https://github.com/wren-lang/wren), which is included and is the
> default. [`wren-vm`](crates/wren-vm) is an experimental second VM, in Rust without
> unsafe code. Programs have to choose it.

## Crate Overview

This workspace contains these crates:

| Crate | Description |
|---|---|
| [`wren-vm`](crates/wren-vm) | Experimental VM in Rust without unsafe code, with its own embedding API. Can limit the memory and run time of scripts, and works without `std` |
| [`wren-compiler`](crates/wren-compiler) | Compiles Wren to bytecode, for both VMs — `no_std` compatible |
| [`wren-core`](crates/wren-core) | The compiler, and safe access to the C VM: running code, foreign classes, slots, debugging |
| [`wren-vm-sys`](crates/wren-vm-sys) | The upstream C VM from `ext/wren` with raw bindings, compiled at build time |
| [`wren-syntax`](crates/wren-syntax) | Standalone Wren lexer, parser, and AST — `no_std` compatible, no runtime dependency |
| [`wren-analyzer`](crates/wren-analyzer) | Static analyzer and linter; produces a symbol index and diagnostics from the AST |
| [`wren-lsp`](crates/wren-lsp) | Full Language Server Protocol server (completions, go-to-definition, rename, formatting, and more) |
| [`wren-dap`](crates/wren-dap) | Debug Adapter Protocol server — line breakpoints, call-stack inspection, stepping, and local-variable views over stdio, with either VM |
| [`wren-cli`](crates/wren-cli) | Command-line interpreter (`wren` binary) for running `.wren` scripts |
| [`wren-macros`](crates/wren-macros) | Proc-macro helpers — `#[derive(WrenForeign)]`, `#[wren_methods]` |
| [`wren`](crates/wren) | High-level Rust embedding API (facade over `wren-core` + `wren-macros`) |
| [`wren-reference`](crates/wren-reference) | Upstream Wren with its own compiler, to compare `wren-core` against in tests |

## Quick Start

### Prerequisites

* [Rust 1.88+](https://rustup.rs/) (stable)
* A C compiler (used at build time to compile the bundled C VM)
* The submodule with the C sources: `git submodule update --init`

### Building

```sh
cargo build --workspace --release
```

### Running Wren Scripts

```sh
# Run a .wren script
cargo run --bin wren --release -- examples/classes.wren

# Run the game of life demo
cargo run --bin wren --release -- examples/game_of_life.wren

# Use the VM in Rust
cargo run --bin wren --release -- --vm rust examples/classes.wren
```

### Embedding in Rust

Add to your `Cargo.toml`:

```toml
[dependencies]
wren = { git = "https://github.com/FirestormAudio/wren-rs.git" }
```

```rust
use wren::WrenVm;

fn main() {
    let mut vm = WrenVm::new(|text| print!("{}", text));
    vm.interpret("main", r#"System.print("Hello from Wren!")"#).unwrap();
}
```

#### Foreign Classes

Use the proc-macro helpers to expose Rust types to Wren with minimal boilerplate:

```rust
use wren::prelude::*;

#[derive(WrenForeign)]
struct Counter { value: f64 }

#[wren_methods]
impl Counter {
    #[wren(constructor)]
    fn new() -> Self { Counter { value: 0.0 } }

    #[wren]
    fn increment(&mut self, amount: f64) { self.value += amount; }

    #[wren(getter)]
    fn value(&self) -> f64 { self.value }
}
```

See the [examples](crates/wren/examples) directory for more, including manual
C-style FFI bindings, class registries, fibers, and a REPL.

See the [`wren` README](crates/wren/README.md#limits) for what scripts can and cannot
do to your program.

## Debugging (experimental)

The `debug` feature supports line breakpoints, pause/resume, call-stack
inspection, **stepping (over/into/out), and in-scope local-variable inspection**
via `wren_core::vm::DebugSession`. Build with `--features debug`.

VS Code users can debug `.wren` files directly: press **F5** with a `.wren` file
open (zero-config) using the `wren-language` extension and `wren-dap` adapter.
See [`editors/vscode/README.md`](editors/vscode/README.md) for setup details, and
[`docs/debugger-roadmap.md`](docs/debugger-roadmap.md) for what is deliberately
unbuilt and why.

## Testing

```sh
# All tests (unit, integration, and .wren test suite)
cargo test --workspace

# .wren language test suite only
cargo test -p wren-core --test wren_test_suite

# Clippy lints
cargo clippy --workspace --all-targets -- -D warnings

# Formatting check
cargo fmt --all -- --check
```

## Examples

### Wren Scripts (`examples/`)

| Script | Description |
|---|---|
| [`classes.wren`](examples/classes.wren) | Classes, inheritance, and polymorphism |
| [`fibers.wren`](examples/fibers.wren) | Fibers, generators, and cooperative multitasking |
| [`functional.wren`](examples/functional.wren) | Closures, higher-order functions, memoization |
| [`foreign_counter.wren`](examples/foreign_counter.wren) | Foreign class counter example |
| [`game_of_life.wren`](examples/game_of_life.wren) | Conway's Game of Life |
| [`repl_demo.wren`](examples/repl_demo.wren) | REPL demonstration |
| [`task_scheduler.wren`](examples/task_scheduler.wren) | Fiber-based task scheduler |
| [`vec2_matrix.wren`](examples/vec2_matrix.wren) | 2D vector and matrix math |

### Rust Embedding (`crates/wren/examples/`)

| Example | Description |
|---|---|
| [`hello_wren.rs`](crates/wren/examples/hello_wren.rs) | Basic VM setup and `interpret()` |
| [`error_handling.rs`](crates/wren/examples/error_handling.rs) | Handling compile and runtime errors |
| [`foreign_example.rs`](crates/wren/examples/foreign_example.rs) | Foreign classes — manual slot API |
| [`foreign_codegen_example.rs`](crates/wren/examples/foreign_codegen_example.rs) | Foreign classes — proc-macro codegen |
| [`multiple_foreign_classes.rs`](crates/wren/examples/multiple_foreign_classes.rs) | Multiple foreign classes with registries |
| [`task_scheduler.rs`](crates/wren/examples/task_scheduler.rs) | Foreign type wrapping `std::time::Instant` |
| [`vec2_matrix.rs`](crates/wren/examples/vec2_matrix.rs) | Foreign math types with custom constructors and `ToSlot`/`FromSlot` |
| [`repl.rs`](crates/wren/examples/repl.rs) | Persistent VM state and error recovery across multiple `interpret()` calls |

Run any Rust example with:

```sh
cargo run --package wren --example hello_wren
```

## Documentation

* **Language guide:** [wren.io](http://wren.io/) — syntax, classes, fibers, modules, and more
* **Contributing:** [CONTRIBUTING.md](CONTRIBUTING.md)
* **Changelog:** [CHANGELOG.md](CHANGELOG.md)

## License

MIT — see [LICENSE](LICENSE) for details.

Copyright (c) 2013-2021 Robert Nystrom and Wren Contributors  
Copyright (c) 2026 Katherine Whitlock
