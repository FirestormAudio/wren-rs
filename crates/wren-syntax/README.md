# wren-syntax

Standalone parser and AST for the Wren programming language.

This crate provides:
- A **lexer** that tokenizes Wren source code with full span (byte offset) information
- An **AST** (Abstract Syntax Tree) representation of Wren programs
- A **parser** that produces ASTs with error recovery for IDE use
- A **visitor** trait for AST traversal and analysis
- **Diagnostics** with span information for error reporting

## Design

This crate is intentionally standalone — it has **no dependency on `wren-core`** and does not
require a VM, GC, or any runtime. This makes it suitable for use in:

- Static analysis tools
- Language servers (LSP)
- Code formatters
- Linters
- Documentation generators

## Usage

```rust
use wren_syntax::{parse, SyntaxVisitor};

let source = r#"
class Greeter {
    construct new(name) {
        _name = name
    }
    greet() {
        System.print("Hello, %(_name)!")
    }
}
"#;

let result = parse(source);
for diagnostic in &result.diagnostics {
    eprintln!("{}", diagnostic);
}
// result.module contains the parsed AST
```
