# wren-analyzer

Static analyzer for the [Wren programming language](http://wren.io/), built on top of [`wren-syntax`](../wren-syntax).

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Overview

`wren-analyzer` performs multiple analysis passes over a parsed Wren AST to produce a symbol index and diagnostics:

- **Symbol indexing** — tracks definitions and references for classes, methods, fields, variables, and imports
- **Scope resolution** — resolves variable and method references to their declarations
- **Static diagnostics** — reports undefined references, unused variables, and other semantic issues

## Usage

```rust
use wren_analyzer::Analyzer;
use wren_syntax::parser::parse;

let result = parse(source);
let analysis = Analyzer::analyze(&result.module);

for diag in &analysis.diagnostics {
    eprintln!("{:?}", diag);
}
```

## License

MIT — see [LICENSE](../../LICENSE) for details.
