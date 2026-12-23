# wren-analyzer

Static analyzer for the [Wren programming language](http://wren.io/), built on top of [`wren-syntax`](../wren-syntax).

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Overview

- **Symbol index**: all definitions and references in a file, and which definition each reference refers to
- **Diagnostics**: unused and redeclared variables, unreachable code, misplaced `this`, `super` and `break`, and other mistakes

Which method a call refers to is only known if the class of the receiver is, as in
`this.method` and `Class.method`. Other calls are matched by name and number of
arguments.

## Usage

```rust
use wren_analyzer::{analyze, SymbolIndex};
use wren_syntax::parser::parse;

let source = "var used = 1\nvar unused = used";
let diagnostics = analyze(source);
assert_eq!(diagnostics.len(), 1);
assert_eq!(diagnostics[0].message, "Module variable 'unused' is never used");

let index = SymbolIndex::build(&parse(source).module);
let symbol = index.symbol_at(4).unwrap();
assert_eq!(index.occurrences(&symbol).len(), 2);
```

## License

MIT — see [LICENSE](../../LICENSE) for details.
