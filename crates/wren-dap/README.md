# wren-dap

A [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/)
server for the Wren scripting language, built on `wren-core`'s debug backend.

The program runs in the C VM of `wren-core`. `wren-dap --vm rust`, or `"vm": "rust"` in
the arguments of the `launch` request, uses the VM in Rust of `wren-vm` instead. With
`wren --inspect`, `--vm rust` does the same. Both stop at the same lines and show the
same, except that only the Rust VM knows the names of inherited fields. With the C VM they
are `field 0`, `field 1` and so on. The Rust VM shows at most the 10,000 innermost calls of
a fiber.

Launch a `.wren` file under a DAP client and set line breakpoints, inspect the
call stack, step over/into/out, continue, and view program output. Variable
inspection covers both in-scope **stack locals** and **module-level variables**;
structured values (lists, maps, instances) are expandable with named fields
(instance fields use their Wren names, e.g. `_x`, `_y`). Expression evaluation
is available in the watch panel and on hover. Communicates over stdio using
DAP's `Content-Length` framing.

Status: experimental. The adapter itself supports `launch`. To attach to a running program, start it with `wren --inspect`, see below.

## Status / Limitations

- Variable inspection reports two scopes per frame: **Locals** (in-scope stack
  variables, and the variables of outer functions that a closure uses) and **Module** (module-level `var` declarations visible from the
  current frame's module).
- Lists and instances are expandable in the variables tree. List elements are
  indexed as `[0]`, `[1]`, …; instance fields use their Wren source names
  (e.g. `_x`, `_y` — the leading underscore is part of the name). Maps are
  also expandable; entries appear in hash-table order (not insertion order).
- **Watch / hover evaluation** (`supportsEvaluateForHovers: true`): the watch
  panel and hover tooltip evaluate read-only Wren expressions. Supported:
  identifiers (`n`), field access (`x.foo`), subscript indexing (`list[0]`),
  unary and binary operators (`-n`, `n + 1`, `x > 5`), and logical operators
  (`a && b`, `a || b`). Structured results (lists, maps, instances) are
  expandable just like variables.
  **Limits:** method/getter calls, ranges (`..`, `...`), and assignment are not
  supported and report an error inline. Evaluation is read-only; no side effects.
- **Conditional breakpoints** (`supportsConditionalBreakpoints: true`): add a
  condition expression (e.g. `i == 2`) to a breakpoint; the VM only stops when
  the expression is truthy. A condition that errors at runtime warns once via an
  `output` event and does not stop again for that line.
- **Logpoints** (`supportsLogPoints: true`): set a `logMessage` (e.g. `x={x}`)
  instead of a condition; `{expr}` placeholders are interpolated and emitted as
  `output` events without stopping the program.
- **Pause**: send a `pause` request to interrupt a running program at the very
  next source line. The VM emits a `stopped` event with `reason: "pause"`.
- **Fibers as threads**: when stopped inside a `Fiber.call`/`Fiber.try` worker,
  the Threads / Call-Stack view lists the current fiber and its suspended callers
  as separate DAP threads. You can inspect each fiber's stack frames, scopes,
  local variables, and evaluate expressions in them.
  Limitations: only the current fiber and its direct caller chain are enumerable
  (arbitrary suspended fibers held in variables are not listed); resume and step
  commands (`continue`, `next`, `stepIn`, `stepOut`) are global — they advance
  the whole VM, not a single fiber.
- Stepping (`next`, `stepIn`, `stepOut`) is supported.
- **TCP attach server** (`wren --inspect[=PORT] script.wren`): the CLI can host
  a DAP server over TCP (default port 4711) and wait for an editor to attach.
  Configure your editor with a DAP `attach` request to `127.0.0.1:PORT`. On
  disconnect the program detaches and continues (best-effort) to completion.
  Limitations: localhost only, no auth/TLS, one client at a time; the server
  waits for the client before running the script.
- **Exception breakpoints** (`supportsExceptionInfoRequest: true`): the
  debugger can break on runtime errors. Two filters are available in the
  editor's Breakpoints panel:
  - **All Runtime Errors** (`filter: "all"`) — stops at every runtime error,
    including those caught by `Fiber.try`.
  - **Uncaught Errors** (`filter: "uncaught"`, default) — stops only when
    the error is not caught by a `Fiber.try` call.

  At an exception stop you can inspect the failing frame's call stack,
  locals, and module variables, and evaluate expressions. The `exceptionInfo`
  DAP request returns the error description (e.g. `"list index out of bounds"`).
  Resuming via `continue` lets the error propagate: if caught by `Fiber.try`
  the program recovers; otherwise it terminates.
- **Hit counts** (`supportsHitConditionalBreakpoints: true`): a breakpoint's
  `hitCondition` gates on how many times it has been hit rather than stopping
  every time. Supported forms: `N` (stop on exactly the Nth hit), `>=N`, `>N`,
  `<N`, and `%N` (stop every Nth hit). Hit counts persist across `continue` and
  are not reset by pausing/stepping.
- **Function breakpoints** (`supportsFunctionBreakpoints: true`, DAP
  `setFunctionBreakpoints`): break when a named function or method is entered,
  regardless of source location. A bare name (e.g. `greet`) matches any arity;
  a full signature (e.g. `greet(_)`) matches only that arity. The stop reason
  is `"function breakpoint"`. Function breakpoints also accept `condition` and
  `hitCondition`, evaluated the same way as for line breakpoints.
  **Limitations**: function names carry no class prefix, so `Foo.bar` and
  `Bar.bar` both match a breakpoint on `bar`; all anonymous closures share the
  name `<block>`, so a breakpoint on `<block>` stops at every closure entry.
- Data breakpoints are not yet supported.
- **Multi-file support**: `import`ed modules run under the debugger. Breakpoints
  can be set in imported files, and `stackTrace` frames report the correct source
  file (`source.path`).
