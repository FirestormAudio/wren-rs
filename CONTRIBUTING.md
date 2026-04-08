# Contributing to Wren (Rust)

Thank you for your interest in contributing to the Rust implementation of Wren! This document provides guidelines and information for contributors.

## Getting Started

### Prerequisites

- **Rust 1.75+** (stable) — install via [rustup](https://rustup.rs/)
- **Git** — for version control

### Building

```sh
# Clone the repository
git clone https://github.com/wren-lang/wren.git
cd wren

# Build all crates
cargo build --workspace

# Build in release mode
cargo build --workspace --release
```

### Running Tests

```sh
# Run all tests (unit, integration, and .wren test suite)
cargo test --workspace

# Run just the .wren language test suite
cargo test -p wren-core --test wren_test_suite

# Run tests for a specific crate
cargo test -p wren-core
cargo test -p wren-cli
cargo test -p wren-c-api
cargo test -p wren-macros
cargo test -p wren
```

### Formatting & Linting

```sh
# Check formatting
cargo fmt --all -- --check

# Apply formatting
cargo fmt --all

# Run clippy lints
cargo clippy --workspace --all-targets -- -D warnings
```

## Project Structure

| Crate | Description |
|---|---|
| `wren-core` | Core VM — compiler, bytecode, GC, runtime (`no_std` compatible) |
| `wren-cli` | Command-line interpreter for running `.wren` scripts |
| `wren-c-api` | C FFI bindings (`cdylib`/`staticlib`) for embedding from C/C++ |
| `wren-macros` | Proc-macro helpers (`#[wren_methods]`, `#[derive(WrenForeign)]`) |
| `wren` | High-level Rust embedding API (re-exports core + macros) |

## How to Contribute

### Reporting Bugs

- Use the [GitHub Issues](https://github.com/wren-lang/wren/issues) tracker
- Include a minimal reproduction case
- Mention your OS, Rust version, and the crate/version involved

### Suggesting Features

- Open a [GitHub Issue](https://github.com/wren-lang/wren/issues) with the "enhancement" label
- For significant changes, please discuss before writing code — Wren tries hard to stay minimal

### Pull Requests

1. **Fork** the repository and create a feature branch from `main`
2. **Write tests** for any new functionality
3. **Run the full test suite** to ensure nothing is broken: `cargo test --workspace`
4. **Run clippy and fmt** to pass CI checks
5. **Keep commits focused** — one logical change per commit
6. **Write clear commit messages** describing what and why

### Code Style

- Follow standard Rust conventions (`rustfmt` defaults)
- Use `clippy` recommendations — the workspace has lint configuration in the root `Cargo.toml`
- Add doc comments (`///`) to public API items
- Prefer safe Rust; document any `unsafe` blocks with a `// SAFETY:` comment

### Adding Examples

Examples help users understand how to use Wren. When adding examples:

- Place Rust embedding examples in `crates/wren/examples/`
- Place standalone `.wren` script examples in `examples/`
- Add an `[[example]]` entry to the appropriate `Cargo.toml`
- Test that your example runs with `cargo run --package wren --example <name>`

## Architecture Overview

The Rust port aims for complete feature parity with the original C implementation:

- **Single-pass compiler** — compiles Wren source to bytecode in one pass
- **Stack-based VM** — executes bytecode with a compact instruction set
- **Mark-and-sweep GC** — automatic memory management with finalizer support
- **Fiber-based concurrency** — lightweight cooperative coroutines
- **`no_std` core** — the VM core (`wren-core`) has no dependency on `std`

## License

By contributing, you agree that your contributions will be licensed under the [MIT License](LICENSE).

## Questions?

If you have questions about contributing, feel free to open a discussion or issue on GitHub.
