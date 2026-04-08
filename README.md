# Wren

**A small, fast, class-based concurrent scripting language — implemented in Rust.**

[![CI](https://github.com/FirestormAudio/wren-rs/actions/workflows/rust.yml/badge.svg)](https://github.com/FirestormAudio/wren-rs/actions/workflows/rust.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.75%2B-orange.svg)](https://www.rust-lang.org/)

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

* **Wren is fast.** A bytecode compiler with small but noticeable optimizations
    helps Wren [compete with other dynamic
    languages](http://wren.io/performance.html).

* **Wren is class-based.** There are lots of scripting languages out there,
    but many have unusual or non-existent object models. Wren places
    [classes](http://wren.io/classes.html) front and center.

* **Wren is concurrent.** Lightweight [fibers](http://wren.io/concurrency.html)
    are core to the execution model and let you organize your program into an
    army of communicating coroutines.

* **Wren is embeddable.** Wren is intended for embedding in applications.
    It has no dependencies and a small standard library.

> For the original C implementation, see [wren-lang/wren (C)](https://github.com/wren-lang/wren/tree/main).

---

## Crate Overview

This workspace is organized as a Cargo workspace with seven crates:

| Crate | Description |
|---|---|
| [`wren-core`](crates/wren-core) | Core VM — single-pass compiler, bytecode, mark-and-sweep GC, runtime |
| [`wren-syntax`](crates/wren-syntax) | Wren programming language parser and AST |
| [`wren-analyzer`](crates/wren-analyzer) | Static analyzer for the Wren programming language |
| [`wren-lsp`](crates/wren-lsp) | Language Server Protocol implementation for Wren |
| [`wren-cli`](crates/wren-cli) | Command-line interpreter for running `.wren` scripts |
| [`wren-macros`](crates/wren-macros) | Proc-macro helpers — `#[derive(WrenForeign)]`, `#[wren_methods]` |
| [`wren`](crates/wren) | High-level Rust embedding API (re-exports core + macros) |

## Quick Start

### Prerequisites

* [Rust 1.75+](https://rustup.rs/) (stable)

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
```

### Embedding in Rust

Add to your `Cargo.toml`:

```toml
[dependencies]
wren = { git = "https://github.com/FirestormAudio/wren-rs.git" }
```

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

See the [examples](crates/wren/examples) directory for more, including foreign
function bindings and proc-macro codegen.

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
| [`hello_wren.rs`](crates/wren/examples/hello_wren.rs) | Basic VM usage |
| [`foreign_example.rs`](crates/wren/examples/foreign_example.rs) | Foreign functions (manual C-style API) |
| [`foreign_codegen_example.rs`](crates/wren/examples/foreign_codegen_example.rs) | Foreign functions (proc-macro codegen) |
| [`multiple_foreign_classes.rs`](crates/wren/examples/multiple_foreign_classes.rs) | Multiple foreign classes with registries |
| [`fiber_example.rs`](crates/wren/examples/fiber_example.rs) | Fibers and concurrency |
| [`error_handling.rs`](crates/wren/examples/error_handling.rs) | Error handling patterns |
| [`game_of_life.rs`](crates/wren/examples/game_of_life.rs) | Conway's Game of Life via Wren |
| [`repl.rs`](crates/wren/examples/repl.rs) | Interactive REPL |
| [`task_scheduler.rs`](crates/wren/examples/task_scheduler.rs) | Fiber-based task scheduler |
| [`vec2_matrix.rs`](crates/wren/examples/vec2_matrix.rs) | Foreign 2D vector and matrix types |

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
