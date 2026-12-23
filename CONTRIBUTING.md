# Contributing to Wren (Rust)

Thank you for your interest in contributing to the Rust implementation of Wren! This document provides guidelines and information for contributors.

## Getting Started

### Prerequisites

- **Rust 1.88+** (stable) — install via [rustup](https://rustup.rs/)
- **A C compiler** — for the C VM

### Building

```sh
# Clone the repository, with the C sources in the ext/wren submodule
git clone --recurse-submodules https://github.com/FirestormAudio/wren-rs.git
cd wren-rs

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
cargo test -p wren-lsp

# Run the tests of the debugger, which is an optional feature
cargo test -p wren-core --features debug

# Run the tests of the VM in Rust with its optional features, and with none
cargo test -p wren-vm --features budget,debugger,std
cargo test -p wren-vm --no-default-features

# Compare with upstream Wren on random programs
cargo test -p wren-reference

# Check the C code. The first enables its assertions, the second needs nightly.
CFLAGS=-DDEBUG cargo test -p wren-core -p wren --features wren-core/debug --tests
RUSTFLAGS=-Zsanitizer=address CFLAGS="-fsanitize=address -fno-omit-frame-pointer" \
    cargo +nightly test -p wren-core -p wren --features wren-core/debug --tests --target x86_64-unknown-linux-gnu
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
| `wren-syntax` | Lexer, parser and AST, and how imports are resolved (`no_std`) |
| `wren-compiler` | Compiles to bytecode (`no_std`) |
| `wren-vm` | Experimental VM in Rust, without unsafe code (`no_std`) |
| `wren-core` | Safe access to the C VM: foreign classes, slots, the debugger |
| `wren-vm-sys` | The C VM from `ext/wren`, with a shim and raw bindings |
| `wren-macros` | Proc macros (`#[wren_methods]`, `#[derive(WrenForeign)]`) |
| `wren` | High-level Rust embedding API (re-exports core + macros) |
| `wren-analyzer` | Symbol index and diagnostics (`no_std`) |
| `wren-lsp` | Language server |
| `wren-dap` | Debug adapter |
| `wren-cli` | The `wren` command |
| `wren-reference` | Upstream Wren including its compiler, to compare against in tests |

The VS Code extension is in `editors/vscode`.

`ext/wren` is a submodule with upstream Wren, and is never modified. The few
changes to the VM are made in a copy when it is compiled, by
`crates/wren-vm-sys/build.rs`. `ext/wren/test` is run as part of the tests. Files
in `test` add to it, or replace the file with the same path.

## How to Contribute

### Reporting Bugs

- Use the [GitHub Issues](https://github.com/FirestormAudio/wren-rs/issues) tracker
- Include a minimal reproduction case
- Mention your OS, Rust version, and the crate/version involved

### Suggesting Features

- Open a [GitHub Issue](https://github.com/FirestormAudio/wren-rs/issues) with the "enhancement" label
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

1. `wren-syntax` parses source code into an AST. All tools share this parser. It
   limits how deeply code can nest, because everything after it is recursive.
2. `wren-compiler` turns the AST into instructions, and resolves variables
   like upstream's compiler does. Both VMs use it.
3. `wren-core::vm::serialize` encodes them as the bytecode of the C VM, and
   `wren-core::vm` builds C function objects from that.
4. The C VM runs them. It calls back into Rust for foreign methods, imports,
   output, errors and compiling code at runtime.

The C VM trusts its caller: its assertions are compiled out, so a wrong slot,
type, or stack size corrupts memory. `wren-core` has to check everything that
scripts or safe Rust code can influence. The behavior should be the same as
upstream's, which `wren-reference` tests.

`wren-vm` replaces steps 3 and 4. Its loader translates the bytecode into its own
instructions, which a safe interpreter runs. `unsafe` is forbidden in this crate, so
a mistake in it can be a panic or a wrong result, but should not corrupt memory.
[docs/design/wren-vm-host-api.md](docs/design/wren-vm-host-api.md) describes its
embedding API.

The C VM stays the default. A change of the language or of the macros has to work
with both: `crates/wren/tests/bindings` has the tests that they share.

## License

By contributing, you agree that your contributions will be licensed under the [MIT License](LICENSE).

## Questions?

If you have questions about contributing, feel free to open a discussion or issue on GitHub.
