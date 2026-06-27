# wren-dap

A [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/)
server for the Wren scripting language, built on `wren-core`'s debug backend.

Launch a `.wren` file under a DAP client and set line breakpoints, inspect the
call stack and in-scope local variables, step over/into/out, continue, and view
program output. Communicates over stdio using DAP's `Content-Length` framing.

Status: experimental MVP. Single-file `launch` only (no `attach`, conditional
breakpoints, `evaluate`, or fibers-as-threads yet).

## Status / Limitations

- Local-variable inspection covers in-scope **stack locals** (variables inside
  blocks or functions). Module-level top-level `var` declarations are module
  variables and are not currently listed in the `variables` response.
- Stepping (`next`, `stepIn`, `stepOut`) is supported for single-threaded
  programs; fiber-based concurrency is not yet modelled as separate DAP threads.
- Only `launch` is supported; `attach` is not implemented.
- Conditional breakpoints and `evaluate` expressions are deferred.
