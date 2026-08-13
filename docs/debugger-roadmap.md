# Wren debugger — roadmap and rejected alternatives

The source-level debugger (`wren-core`'s `debug` feature, the `wren-dap` adapter,
and the VS Code integration) is feature-complete for everyday use. This file
records what was deliberately left unbuilt and what was considered and rejected,
so neither has to be rediscovered.

User-facing behaviour and its limitations are documented in
[`editors/vscode/README.md`](../editors/vscode/README.md) — this file is the
engineering backlog, not a user manual.

## Not yet built

**Data breakpoints / watchpoints.** Break when a variable's value changes. The
largest remaining item: the C VM has no write barrier to hook, so it needs
per-line change-detection polling of watched slots inside the debug hook. Cost
scales with the number of watches, not the program.

**`setVariable`.** Writing values back from the client. The evaluator
(`eval_node` in `crates/wren-core/src/vm/debug.rs`) is deliberately read-only and
never re-enters the VM; assignment would need a way to store into a live frame
slot without running bytecode.

**Evaluator gaps.** `evaluate` supports identifiers, `this`, fields, property
reads (`x.foo` resolves the `_foo` field), single-arg subscripts, unary `-`/`!`,
`&&`/`||`, binary operators, and number/bool/null/string literals. Still
unsupported, each returning an inline error: method and getter *calls* with
behaviour, `super`, ranges (`..`/`...`), `is` type checks, ternary `?:`, string
interpolation, list/map literals, assignment, and bitwise/shift operators
(including `~` — Wren numbers are `f64`, so bit ops need defined truncation
semantics first).

**VS Code packaging.** The extension resolves `wren-dap` from the workspace build
plus the `wren.dap.path` setting. Shipping per-platform binaries inside the
`.vsix` is unimplemented, as is an `@vscode/test-electron` headless end-to-end
harness — the current TypeScript test drives the real binary over stdio instead.

## Considered and rejected

**A GDB Remote Serial Protocol stub.** GDB's memory-and-register model maps
poorly onto a dynamic bytecode VM, and DAP gives markedly better editor UX. The
debug core is protocol-agnostic, so an RSP adapter remains possible if the need
ever appears — this is a judgement about payoff, not a technical blocker.

**Line-boundary gating of the hook in C.** A performance optimisation that would
skip the hook except on line boundaries. Rejected as unnecessary: the hook only
runs while a debug session is active, and it is a no-op on threads without one.
Feature-off builds are byte-identical either way.

## Accepted design limitations

These are consequences of the C VM's data model rather than unfinished work, and
are unlikely to change:

- **Modules are keyed by file stem**, so two `.wren` files with the same basename
  in different directories are not distinguished by `setBreakpoints`.
- **Function names carry no class prefix** (`Foo.bar` and `Bar.bar` both match a
  breakpoint on `bar`), and every anonymous closure is named `<block>`.
- **Only the current fiber and its caller chain are enumerable** as DAP threads;
  suspended fibers held in variables cannot be discovered. Stepping and continue
  are global, never per-fiber.
- **Map entries render in hash-table order**, not insertion order.

## History

Built over twelve phases; the per-phase design specs and implementation plans
lived in `docs/superpowers/` and were removed once the work shipped. They remain
in git history — `git log --diff-filter=D --stat -- docs/superpowers` will find
the removal commit. Architecture rationale that outlived those documents now
lives next to the code it explains: the parked-hook / thread-local dispatch model
at the top of `crates/wren-core/src/vm/debug.rs`, and the build-time C patching
strategy with its anchor assertions in `crates/wren-core/build.rs`.
