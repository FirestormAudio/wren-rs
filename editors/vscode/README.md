# Wren Language Support for VS Code

Provides rich language support for the [Wren](https://wren.io/) programming language.

## Features

- **Syntax Highlighting** — Full TextMate grammar for `.wren` files
- **Error Diagnostics** — Real-time parse error and lint warnings
- **Document Symbols** — Outline view showing classes, methods, and variables
- **Bracket Matching** — Auto-closing pairs and bracket highlighting

## Requirements

The extension uses the `wren-lsp` language server for diagnostics and symbols.

### Building the LSP server

From the repository root:

```sh
cargo build --release -p wren-lsp
```

The binary will be at `target/release/wren-lsp` (or `wren-lsp.exe` on Windows).
The extension will automatically find it in `target/release/` or `target/debug/`.

Alternatively, set the path explicitly in VS Code settings:

```json
{
  "wren.lsp.path": "/path/to/wren-lsp"
}
```

## Extension Settings

| Setting | Default | Description |
|---------|---------|-------------|
| `wren.lsp.path` | `""` | Path to the `wren-lsp` binary |
| `wren.lsp.enabled` | `true` | Enable/disable the language server |

## Development

```sh
cd editors/vscode
npm install
npm run compile
```

To test the extension, press `F5` in VS Code with this folder open.

## Packaging

```sh
cd editors/vscode
npx vsce package
```

This produces a `.vsix` file for distribution.

## Debugging

Debug a Wren script directly in VS Code:

1. Build the debug adapter: `cargo build -p wren-dap` (or set `wren.dap.path`
   to a `wren-dap` binary).
2. Open a `.wren` file, set breakpoints in the gutter, and press **F5**
   (zero-config: the active file is launched automatically).

Supported: line breakpoints, call stack, in-scope local variables, step
over/into/out, continue, and program output.

Current limitations (experimental): single-file `launch` only (no attach);
local-variable inspection covers in-scope stack locals, not module-level
top-level `var`s. Configure the adapter binary with the `wren.dap.path` setting.
