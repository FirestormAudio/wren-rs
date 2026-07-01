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

Supported: line breakpoints, call stack, step over/into/out, continue, and
program output. Variable inspection covers both in-scope **locals** and
**module-level variables** (two scopes per frame). Lists, maps, and instances
are **expandable** in the variables tree — instance fields show their Wren
source names (e.g. `_x`, `_y`); map entries appear in hash-table order.

**Watch panel and hover** evaluate Wren expressions while stopped at a
breakpoint. Supported forms: identifiers (`n`), field access (`x.foo`),
subscript indexing (`list[0]`), and operators (`x > 5`, `n + 1`). Structured
results are expandable just like variables. Limits: method/getter calls,
ranges, and assignment are not supported (they report an error inline);
evaluation is read-only with no side effects.

**Conditional breakpoints**: right-click a breakpoint in the gutter and add a
condition (e.g. `i == 2`); the program only stops when the expression is truthy.
A condition that errors at runtime warns once in the Debug Console and does not
stop again for that line.

**Logpoints**: set a log message (e.g. `x={x}`) instead of a condition;
`{expr}` placeholders are evaluated and the result is printed to the Debug
Console without stopping the program.

**Pause**: use the pause button (or the Command Palette's "Debug: Pause") to
interrupt a running program at the next source line.

**Exception breakpoints**: open the Breakpoints panel and check **Uncaught
Errors** (default) or **All Runtime Errors** to break on runtime errors. At an
exception stop you can inspect the failing frame (stack, variables, evaluate)
and read the error message in the Debug Console via the "Exception Info" hover.
Resuming (`F5`) lets the error propagate — caught by a `Fiber.try`, or the
program terminates.

**Fibers as threads**: when stopped inside a `Fiber.call`/`Fiber.try` worker,
the Threads and Call Stack panels list the current fiber and its suspended
callers as separate threads. You can select any listed fiber and inspect its
stack frames, locals, module variables, and evaluate expressions in them.
Limitations: only the current fiber and its direct caller chain are listed —
arbitrary suspended fibers held in variables are not enumerable. The
continue/step buttons advance the whole VM (all fibers), not a single fiber.

**Multi-file programs**: `import`ed modules run under the debugger. Set
breakpoints in any imported `.wren` file; the call stack shows the correct
source file for each frame. Note: modules are identified by file **stem** (the
filename without `.wren`), so two files with the same basename in different
directories are not distinguished. Flat project layouts are unaffected.

**TCP attach / `--inspect` mode**: run `wren --inspect[=PORT] script.wren` in a
terminal to start the Wren script under a DAP TCP server (default port 4711).
The process waits for an editor to connect before running. Configure a DAP
`attach` launch entry in `.vscode/launch.json` pointing to `127.0.0.1:PORT`.
On disconnect the debugger detaches and the script continues (best-effort) to completion.
Limitations: localhost only, no auth/TLS, one client at a time; the server
waits for the client before running the script.

**Hit counts**: right-click a breakpoint in the gutter and add a hit count
condition. Supported forms: `N` (stop on exactly the Nth hit), `>=N`, `>N`,
`<N`, and `%N` (stop every Nth hit). Hit counts persist across continue and
are not reset by pausing/stepping.

**Function breakpoints**: add an entry to the Breakpoints panel's "Function
Breakpoints" section with a function or method name, e.g. `greet`. A bare
name matches any arity; a full signature (e.g. `greet(_)`) matches only that
arity. The program stops on entry to any matching function, with reason
"function breakpoint" in the Debug Console. Function breakpoints also accept
a condition and a hit count, evaluated the same way as for line breakpoints.
Limitations: function names carry no class prefix, so `Foo.bar` and `Bar.bar`
both match a breakpoint on `bar`; all anonymous closures share the name
`<block>`, so a breakpoint on `<block>` stops at every closure entry.

Current limitations (experimental): data breakpoints are not yet supported.
Configure the adapter binary with the `wren.dap.path` setting.
