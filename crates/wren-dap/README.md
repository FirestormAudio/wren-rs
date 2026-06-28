# wren-dap

A [Debug Adapter Protocol](https://microsoft.github.io/debug-adapter-protocol/)
server for the Wren scripting language, built on `wren-core`'s debug backend.

Launch a `.wren` file under a DAP client and set line breakpoints, inspect the
call stack, step over/into/out, continue, and view program output. Variable
inspection covers both in-scope **stack locals** and **module-level variables**;
structured values (lists, maps, instances) are expandable with named fields
(instance fields use their Wren names, e.g. `_x`, `_y`). Communicates over
stdio using DAP's `Content-Length` framing.

Status: experimental MVP. Single-file `launch` only (no `attach`, conditional
breakpoints, `evaluate`, or fibers-as-threads yet).

## Status / Limitations

- Variable inspection reports two scopes per frame: **Locals** (in-scope stack
  variables) and **Module** (module-level `var` declarations visible from the
  current frame's module).
- Lists and instances are expandable in the variables tree. List elements are
  indexed as `[0]`, `[1]`, …; instance fields use their Wren source names
  (e.g. `_x`, `_y` — the leading underscore is part of the name). Maps are
  also expandable; entries appear in hash-table order (not insertion order).
- `evaluate` / watch expressions are not yet supported (planned Phase 6).
- Stepping (`next`, `stepIn`, `stepOut`) is supported for single-threaded
  programs; fiber-based concurrency is not yet modelled as separate DAP threads.
- Only `launch` is supported; `attach` is not implemented.
- Conditional breakpoints are deferred.
