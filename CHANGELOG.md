# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.0] - 2026-04-08

Initial public release of `wren-rs`, a Rust implementation of the [Wren scripting language](http://wren.io/).

### Crates

- **`wren-core`** — Core VM: single-pass compiler, bytecode execution, mark-and-sweep GC, `no_std`-compatible (requires `alloc`)
- **`wren-syntax`** — Parser and AST for the Wren language, usable standalone
- **`wren-analyzer`** — Static analyzer: symbol indexing, scope resolution, and semantic diagnostics
- **`wren-lsp`** — Full Language Server Protocol implementation (go-to-definition, hover, completion, inlay hints, formatting, and more)
- **`wren-cli`** — Command-line interpreter for running `.wren` scripts
- **`wren-macros`** — Proc-macro crate: `#[derive(WrenForeign)]`, `#[wren_methods]`, `#[wren]`
- **`wren`** — High-level Rust embedding API (re-exports core + macros, provides `prelude`)
- **`tree-sitter-wren`** — Tree-sitter grammar and Rust bindings for Wren

### Features

- Complete Wren language feature parity with the reference C implementation
- `no_std` support in `wren-core` (with `alloc`)
- Type-safe foreign class bindings via `WrenForeign` trait and `FromSlot`/`ToSlot` conversions
- `ForeignMethodRegistry` and `ForeignClassRegistry` for organized embedding
- Automatic Wren class declaration generation via `to_wren()` on foreign types
- Full LSP server with 25+ protocol features, powered by `wren-analyzer`
- VS Code extension (`editors/vscode/`) for Wren language support
- Cross-platform CI (Linux, macOS, Windows) with clippy, rustfmt, MSRV, `no_std`, and supply-chain checks
- 560+ automated tests: unit, integration, and the official `.wren` language test suite
- Six Rust embedding examples and eight Wren script examples

[0.4.0]: https://github.com/FirestormAudio/wren-rs/releases/tag/v0.4.0
