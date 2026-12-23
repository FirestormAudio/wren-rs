# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.0] - Unreleased

### Breaking changes

Embedding:

- `WrenError` is the only error type. `CBackendError`, `vm::Result` and `WrenVmResult` are gone. Its variants contain structs with the diagnostics, or the message and stack trace
- `WrenSlotApi` can only be implemented by this crate. Reading lists and variables returns a `WrenResult`, and methods that take a raw handle are `unsafe`
- Reading a slot that is missing or has another type is an error, instead of returning whatever is in memory. New slots hold null
- `make_call_handle` returns null if no method can have that signature, for more than 16 parameters, and for more than 65536 different methods. `call` only accepts handles made by it
- `WrenForeign` requires `'static`, and has no `finalize` and `size_of`. Implement `Drop` instead
- `FinalizerFn` is a C function pointer, and only needed for objects made without `new_foreign`
- Methods from `#[wren_methods]` take and return `FromWren` and `IntoWren` types. Implement these instead of `FromSlot` and `ToSlot`, which now are for the slot API only
- Using a foreign object that a running method borrows mutably is an error in Wren
- Fields with `#[wren(getter)]` have to implement `Clone`
- The messages of `WrenError::Foreign`, and those of errors in foreign methods, have no `Foreign error: ` in front. The latter say which argument is wrong: `Argument 1 must be a number.`
- `ForeignMethodFn` has the variant `Typed`, for the methods from the macros
- Other references to a VM panic while `WrenSlotApi::call` runs, as they could change the arguments of foreign methods, and in `Drop` of a foreign object, as that can run in the middle of a garbage collection
- `wren::Value` is a value of a script. The constants of the compiler are `wren::compiler::Value`
- `#[wren_class(name = "...", module = "...")]` is an option of `#[derive(WrenForeign)]` instead of a macro
- `CWrenVm::interpret_bytecode` is gone, because it was a safe function that ran arbitrary bytecode
- The raw bindings moved to the crate `wren-vm-sys`. `wren_core::vm::ffi` still refers to them

Running scripts:

- `wren dir/main.wren` looks for `import "lib"` in `dir`, instead of in the current directory
- Code that nests too deeply is a compile error. The limit is several hundred parentheses, or about a hundred closures, so that compiling fits on a stack of 256 KB (300 KB if panics unwind). `CompilationContext::max_nesting` can change it. Operators in a row don't count, except in the language server, which allows a thousand

Compiler and tools:

- `Compiler::compile` returns a `CompiledUnit`. `Instruction` has no fused, numeric, `Dup` and `End` variants, and one variant each for `Call` and `Super`
- The operands on the left of operators in the AST, and what follows an `else`, are a `Link` instead of a `Box`
- `SuperExpr` is a struct, and `parse_expression` returns all diagnostics
- The compiler is the crate `wren-compiler`, which works without `std`. `wren_core::compiler` still refers to it. `wren_core::value` and `wren_core::pools` are gone: use `wren_core::Value` and `wren_core::StringPool`
- `wren-core` has no `libm-arch` and `force-soft-floats` features
- `CompilationContext` has no methods for foreign methods, and none to read the pools
- `wren_dap::server::run` and `serve_tcp` take the VM to use, and `wren` reports options that it does not know and invalid ports. `wren_cli::parse_inspect` is gone
- `SymbolIndex` has `symbol_at`, `definitions_of` and `occurrences` instead of `find_definition`, `find_definitions` and `find_references`. `SymbolTable` is gone

### Added

- Lists, maps, `has_module` and `has_variable` in the slot API
- `CWrenVm::with_files`, which loads imported modules from files, and `wren_syntax::modules`, which defines what an import refers to
- `#[wren(constructor)]`, and foreign methods that return a `Result`
- `#[wren_class(no_constructor)]`, for objects that only Rust creates
- Foreign methods can have parameters of all number types, `&str`, `&[u8]`, `Vec`, tuples, `List`, `Map`, `Handle`, `Function`, and references to foreign objects, which are not copied. A number that does not fit, such as 300 for a `u8` or 1.5 for an integer, is an error in Wren
- `Handle` and `Function` release themselves, and are errors with another VM. `Function::call`, `Handle::invoke`, `CWrenVm::variable` and `CWrenVm::create` use Wren code from safe Rust
- Rename, references, definitions and the call hierarchy work across files in the language server, for all files in the workspace
- Any number of foreign methods and finalizers. There was a limit of 256 and 64 per thread
- `wren-vm`, an experimental VM in Rust without unsafe code. It has its own embedding API, in which foreign methods can call Wren, and shares the macros with `wren`. It can limit the memory and run time of scripts, and works without `std`. The C VM is the default
- `wren --vm rust` and `wren-dap --vm rust` run and debug scripts with that VM
- `wren --help`
- The debugger shows the variables of outer functions that a closure uses, and `this` in closures
- `wren-reference`, which runs programs with this and with upstream's compiler and compares the results

### Changed

- Calls of foreign methods from the macros are about ten times as fast

### Fixed

- Stack traces give the same line as upstream for calls that span several lines
- More than 65536 variables in a module are a compile error. They used to be mixed up
- Compiling took time quadratic in the number of variables, methods and calls
- Crashes and memory corruption:
  - numbers that are NaN, from Rust or from `Num.fromString`, if their other bits looked like another value
  - searching for text with the byte 255 in a string
  - strings longer than 2 GB in foreign methods
  - `transferError` on a fiber that did not start yet, and private methods of `System`
  - foreign methods that got arguments of an unexpected type, or an object of another class
  - closures nested seven or more levels deep
  - modules that import many variables, and `break` in some loops, which used more stack than was reserved
  - jumps over more than 64 KB of bytecode, which now are a compile error
  - deeply nested code
  - programs with an allocator other than the one of the system
  - foreign methods that use more slots than they were called with
  - objects of a foreign class that the host does not know
  - private methods of `Meta`, and modules of the host named `random` or `meta`
- Panics in foreign methods abort the fiber instead of the process
- Foreign objects are dropped when they are collected. They used to leak
- Wrong results:
  - constant expressions with negative numbers and bitwise operators, such as `-1 & 255`
  - `super` in static methods, setters and operators, and `super.foo()` if there also is a getter `foo`
  - `Meta.compileExpression`
  - `return` in a function inside a constructor
  - lists, maps, interpolation and classes where a local variable is named `List`, `Map` or `Object`
  - more static fields than there is room for, which overwrote other variables
  - attributes that start with `#!` on the first line
- Block parameters can be on several lines
- Compile errors in imported modules are reported, and have the right module and line
- The macros work in crates that only depend on `wren`
- Renaming a symbol in the language server no longer renames everything else with the same name. It is refused if it is not certain what has to change
- The analyzer reports module variables that are declared twice, have the name of a built-in class, or are used too early, and no longer reports parameters that are only assigned, or `this` in static methods
- The debugger stops in each iteration of a loop that is in one line, steps over calls that switch fibers, and no longer stops at the end of each iteration or in built-in classes. Waiting functions show the line of their call
- Text with invalid UTF-8 is printed with replaced characters. It used to be left out
- Breakpoints only apply to the file they are in, not to all files with that name

### Removed

- The bytecode optimizer. Besides giving wrong results, it did not make programs measurably faster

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
