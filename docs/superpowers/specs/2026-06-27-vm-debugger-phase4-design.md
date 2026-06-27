# Phase 4 — VS Code debugger integration

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–3 (`wren-dap` DAP server merged as `2c84f89`) and the existing `editors/vscode` extension (`wren-language` v0.4.0).

## Goal

Let a user press F5 on a `.wren` file in VS Code and debug it: set line
breakpoints, hit them, inspect the call stack and variables, step, and continue
— by wiring the existing `wren-dap` adapter into the existing `wren-language`
VS Code extension. Verified by a TypeScript test that drives the real `wren-dap`
binary over stdio.

## Roadmap context

This is group **A** of the deferred-feature roadmap. Order: **A (this phase) →
B (rich state inspection) → C (rich execution control) → D (scaling contexts)**.
The only hard cross-group dependency is B-before-C (conditional breakpoints need
expression evaluation). A is independent and chosen first because it makes the
debugger usable and dogfoodable and validates the DAP surface against a real
client.

## Scope

In scope:
- Breakpoints in `.wren` files (`breakpoints` contribution).
- A `wren` debugger type that launches a single `.wren` file via `wren-dap`.
- Zero-config F5: pressing F5 on a `.wren` file with no `launch.json` synthesizes
  a launch configuration (`program: ${file}`).
- A `DebugAdapterDescriptorFactory` that resolves and spawns the `wren-dap`
  binary (reusing the extension's existing binary-resolution pattern).
- A TS subprocess test driving the real binary; `tsc` type-check; manifest sanity.
- Docs (extension README + root/LSP README notes).

Out of scope (deferred):
- Bundling/publishing per-platform `wren-dap` binaries inside the `.vsix` (this
  phase resolves the binary from the workspace build + a setting).
- A headless-VS-Code (`@vscode/test-electron`) end-to-end harness.
- Debug UI niceties beyond the default VS Code debug experience.
- Everything in roadmap groups B/C/D.

## Constraints

- All changes live in `editors/vscode` (the existing extension). No new extension
  and no new Rust crate.
- Mirror the existing extension patterns: `activate(context)` registration into
  `context.subscriptions`; binary resolution like `getServerPath`/`getRuntimePath`
  (setting → workspace `target/{release,debug}/<bin>[.exe]` → PATH).
- esbuild bundling (`src/extension.ts` → `out/extension.js`) and the existing
  `compile`/`check`/`package` scripts stay the source of truth; add a `test`
  script for the new TS test.
- The `wren-dap` binary and its DAP behavior are unchanged by this phase.

## Component 1 — `package.json` contributions

Add to `contributes`:

- `breakpoints`: `[{ "language": "wren" }]`.
- `debuggers`: one entry:
  ```jsonc
  {
    "type": "wren",
    "label": "Wren",
    "languages": ["wren"],
    "configurationAttributes": {
      "launch": {
        "required": ["program"],
        "properties": {
          "program": { "type": "string", "description": "Path to the .wren file to debug.", "default": "${file}" },
          "stopOnEntry": { "type": "boolean", "description": "Break on the first line.", "default": false }
        }
      }
    },
    "initialConfigurations": [
      { "type": "wren", "request": "launch", "name": "Wren: Debug Current File", "program": "${file}" }
    ],
    "configurationSnippets": [
      { "label": "Wren: Debug Current File", "description": "Debug the active .wren file",
        "body": { "type": "wren", "request": "launch", "name": "Wren: Debug Current File", "program": "^\"\\${file}\"" } }
    ]
  }
  ```
  (No static `program`/adapter path here — the adapter is provided by the factory
  in Component 2.)
- `configuration.properties`: add
  ```jsonc
  "wren.dap.path": {
    "type": "string",
    "default": "",
    "description": "Path to the wren-dap debug adapter binary. If empty, searches the workspace's target directory and then PATH."
  }
  ```

`stopOnEntry` is accepted in the config schema for forward-compatibility but is a
no-op for this phase unless `wren-dap` already supports it; the plan treats it as
schema-only (it is not required to function).

## Component 2 — `extension.ts` additions

- `getDapPath(): string` — mirrors `getServerPath`/`getRuntimePath`: returns the
  `wren.dap.path` setting if set, else the first existing of
  `<root>/target/{release,debug}/wren-dap[.exe]`, else `"wren-dap"` (PATH).
- In `activate`, register and push to `context.subscriptions`:
  - `vscode.debug.registerDebugAdapterDescriptorFactory("wren", { createDebugAdapterDescriptor() { return new vscode.DebugAdapterExecutable(getDapPath(), []); } })`.
  - `vscode.debug.registerDebugConfigurationProvider("wren", { resolveDebugConfiguration(_folder, config) { ... } })` — when `config.type`/`config.request`/`config.program` are absent (F5 with no `launch.json`) and the active editor holds a `.wren` file, return a synthesized
    `{ type: "wren", request: "launch", name: "Wren: Debug Current File", program: "${file}" }`; otherwise return `config` unchanged.

These registrations are independent of the LSP client lifecycle; they activate
whenever the extension activates.

## Component 3 — Verification

- **TS subprocess test** (`src/test/dap.test.ts`, run via the test runner chosen
  in the plan — `node --test` or mocha): using `@vscode/debugadapter-testsupport`'s
  `DebugClient` pointed at the built `target/debug/wren-dap`, run:
  `initialize` → assert capabilities (`supportsConfigurationDoneRequest`) →
  `setBreakpoints` (a line in a fixture) → `configurationDone` → `launch` →
  await `stopped` (reason `breakpoint`) → `stackTrace` → `scopes` → `variables`
  (assert a known local name+value) → `continue` → await `terminated`. Against a
  fixture `.wren` (a small block with a stack local, mirroring the `wren-dap`
  fixtures). This validates the real spawned-process stdio path.
- **`tsc --noEmit`** (existing `check` script) type-checks the new `extension.ts`
  code.
- **Manifest sanity test** — assert `package.json`'s
  `contributes.debuggers[0].type === "wren"`, `contributes.breakpoints` includes
  `{ language: "wren" }`, and `wren.dap.path` exists in configuration properties.
- **Coverage honesty:** the VS-Code-specific glue (factory/config-provider
  *activation* inside VS Code) is covered by `tsc` + manual F5, not by an
  automated VS Code harness. The subprocess test covers the adapter/protocol
  boundary, where real bugs live.

The test requires the `wren-dap` binary to be built first (`cargo build -p
wren-dap`); the plan sequences the build before the test and resolves the binary
from `target/debug`.

## Component 4 — Docs

- `editors/vscode/README.md`: add a "Debugging" section (F5 a `.wren` file;
  the `wren.dap.path` setting; current limitations — single-file launch, stack
  locals only, per Phase 3).
- The "VS Code Extension" note in `crates/wren-lsp/README.md` and the root
  `README.md`: mention debugging is now supported by the extension.

## Error handling

- Missing/unresolvable `wren-dap` binary: VS Code surfaces the spawn failure from
  `DebugAdapterExecutable`; additionally the factory may pre-check existence and
  show a `vscode.window.showErrorMessage` directing the user to build `wren-dap`
  or set `wren.dap.path` (mirroring the LSP "server not found" message).
- A failed `launch` (bad program path) is handled by `wren-dap` itself (Phase 3
  behavior); the extension surfaces whatever the adapter returns.

## Testing strategy summary

- `npm run check` (tsc) — type safety.
- `npm test` — manifest sanity + the `DebugClient` subprocess session test
  (requires `cargo build -p wren-dap` first).
- Manual F5 smoke test documented in the extension README for the VS Code glue.
- No regression to the existing LSP functionality (the additions are independent
  of the LSP client code path; `tsc` + existing packaging confirm the extension
  still builds).

## Open risks

- **Test runner / dependency choice:** adding `@vscode/debugadapter-testsupport`
  (+ a runner like mocha or `node --test` with ts execution) is new test infra in
  the extension. The plan must pick one concrete, low-friction setup and wire the
  `test` script. If `DebugClient` proves awkward, a hand-rolled minimal DAP client
  in TS (Content-Length framing, mirroring the Rust codec) is the fallback.
- **Binary path in CI vs local:** the subprocess test depends on a prior cargo
  build; it must resolve `target/debug/wren-dap` relative to the workspace root,
  not the extension dir.
- **`${file}` substitution in tests:** the synthesized config uses VS Code
  variable substitution (`${file}`), which only resolves inside VS Code. The
  subprocess test bypasses the extension/config-provider entirely and passes a
  concrete fixture path to `launch`, so it does not exercise `${file}` — that path
  is covered only by manual F5. The plan should note this explicitly.
