# wren-lsp

Language Server Protocol (LSP) implementation for the [Wren programming language](http://wren.io/).

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Overview

`wren-lsp` provides a full-featured LSP server for Wren, enabling rich editor support in any LSP-compatible editor (VS Code, Neovim, Emacs, etc.). Features include:

- Go to definition, find references, rename and call hierarchy, across the files of a program
- Hover documentation
- Completion suggestions
- Inlay hints for parameter names
- Document symbols and workspace search
- Semantic tokens
- Formatting
- Selection ranges and folding

## Running the Server

```sh
cargo run --bin wren-lsp --release
```

The server communicates over stdin/stdout using the standard LSP JSON-RPC protocol.

## VS Code Extension

A companion VS Code extension is available in [`editors/vscode/`](../../editors/vscode/). The extension now also provides **debugging** (breakpoints, stepping, variable inspection) via `wren-dap`.

## License

MIT — see [LICENSE](../../LICENSE) for details.
