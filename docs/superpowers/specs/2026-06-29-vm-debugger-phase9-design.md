# Phase 9 — multi-file / module breakpoints

**Date:** 2026-06-29
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–8 (debugger + `wren-dap` + VS Code + inspection + evaluate +
conditional bp/logpoints/pause + exception-on-error, latest merge `aaf72a2`).

## Goal

Make the debugger work across `import`ed Wren modules: a program that spans
multiple files runs under the debugger, breakpoints fire in imported modules,
and each stack frame is attributed to its source file so the editor highlights
the right line in the right file. This is the first slice of roadmap group **D**.

## Roadmap context

Group **D** = the remaining large debugger capabilities, sliced into three
independent phases: **Phase 9 — multi-file/module breakpoints** (this), then
Phase 10 — fibers as threads, then Phase 11 — attach. Per-frame source
attribution from this phase also benefits multi-fiber stacks later.

## Why this is needed

Today the DAP `launch` builds the VM with `CWrenVm::new(write_fn)` and installs
**no module loader**, so `import` silently fails in the debugger (the CLI wires
its own filesystem resolver/loader in `crates/wren-cli/src/main.rs`, but the DAP
server does not). Breakpoints are a flat `HashMap<i32, BreakpointSpec>` keyed by
**line only**, with no source/module association; `setBreakpoints` ignores
`arguments.source.path`; and `FrameInfo` carries no source path. So multi-file
programs neither run nor debug.

## Scope

In scope:
- A filesystem module loader in the DAP launch (resolve imports relative to the
  importer's directory; load `<resolved>.wren`), mirroring the CLI, so multi-file
  programs run under the debugger.
- Breakpoints keyed by `(module_name, line)`; the hook matches the current
  frame's module name + line.
- A DAP-layer module-name ↔ absolute-path registry, filled on launch and on each
  import load.
- Per-frame `source { name, path }` in the `stackTrace` response.
- `setBreakpoints` honoring `source.path` (per-file, replacing only that module's
  breakpoints).

Out of scope (deferred):
- Fibers as threads (Phase 10), attach (Phase 11).
- Canonical-absolute-path breakpoint identity (this phase keys by file stem; see
  Documented limitation).
- Breakpoints in modules that are never loaded (they simply never bind/fire).
- Source-map / inline-source (`sourceReference`) support; only on-disk files.

## Constraints

- **No C VM patch.** Phase 9 adds one always-compiled shim (`shimDebugFrameModule`)
  and Rust/DAP changes only — no `build.rs` `wren_vm.c` patch. Feature-off builds
  stay byte-identical for free (the new shim is an unused C function when the
  `debug` feature is off; all callers are debug-gated Rust).
- All debug runtime code stays behind the `debug` feature.
- The hook still runs in the parked-hook model on the VM thread; the new shim is a
  read-only struct read (no VM re-entry, no Value deref in Rust).
- `Breakpoints::from_lines(HashSet<i32>)` keeps working (keys under module
  `"main"`) so Phase 1–8 single-module tests are unaffected.
- No new dependencies (`std::fs`/`std::path` only for the loader).

## Component 0 — breakpoint model keyed by module (`wren-core`)

`Breakpoints` changes its inner map from `HashMap<i32, BreakpointSpec>` to
`HashMap<(String, i32), BreakpointSpec>`:

- `spec(module: &str, line: i32) -> Option<BreakpointSpec>` replaces
  `spec(line)`; the hook calls it with the current frame's module name.
- `set_for_module(module: String, lines: HashMap<i32, BreakpointSpec>)` replaces
  only the entries for `module` (removes that module's existing keys, inserts the
  new ones), leaving other modules' breakpoints intact. DAP `setBreakpoints` is
  per-source, so it must not clobber other files.
- `set(HashMap<(String, i32), BreakpointSpec>)` replaces the whole map (kept for
  whole-state replacement / tests).
- `from_lines(HashSet<i32>) -> HashMap<(String, i32), BreakpointSpec>` keys each
  line under module `"main"` (back-compat for `new`/tests).
- `new(HashSet<i32>)` and `new_with_*` signatures unchanged.

Conditions and logpoints are unchanged — they live on `BreakpointSpec`, which now
simply sits under a `(module, line)` key.

## Component 1 — frame→module shim + hook match (`wren-core`)

New shim in `crates/wren-core/csrc/shim.c` (+ `shim.h` prototype, + `ffi.rs`
decl):

```c
// Module name of the function at frame `raw` (top-relative index, as the other
// shimDebugFrame* take). Returns "" for the core module (no name) or on error.
const char* shimDebugFrameModule(ObjFiber* fiber, int raw);
```

It reads `frame->closure->fn->module->name->value` (the same `fn->module` access
path `shimDebugModuleVarName` already uses), returning the C string or `""`.

In the hook stop-decision (`debug_hook_trampoline`), the current line's spec
lookup becomes module-aware:
```rust
let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, raw_top) });
let spec = hook.breakpoints.spec(&module, line);
```
where `raw_top` is the innermost frame's top-relative index (`frame_count - 1 -
0`). Everything downstream (logpoint emit, condition eval, step/pause) is
unchanged.

`FrameInfo` gains a `module: String` field, populated in `collect_frames` from
`shimDebugFrameModule` for each frame.

## Component 2 — module registry + loader (`wren-dap`)

A shared `ModuleRegistry` (mirrors `Pause`/`ExceptionFilters` sharing):
```rust
#[derive(Clone, Default)]
pub struct ModuleRegistry(Arc<Mutex<HashMap<String, String>>>); // module name -> abs path
// record(name, path), path_for(name) -> Option<String>
```
Created once in `server.rs run()`, threaded through `spawn_driver`/`launch`, and
also held by the reader thread for `setBreakpoints`.

The DAP `launch` installs a filesystem resolve/load on the VM (using the existing
`CWrenVm` module-callback API the CLI uses):
- **resolve**`(importer, name)`: resolve `name` relative to the importer's
  directory (mirror `crates/wren-cli/src/main.rs`); return the resolved logical
  module name.
- **load**`(name)`: read `<resolved-path>.wren`; on success, `registry.record(name,
  canonical_abs_path)` and return the source; on miss, return `None`.
- At launch, also `registry.record(main_module_stem, canonical(program_path))`.

The main module name remains the program's file stem (unchanged from today).

## Component 3 — setBreakpoints per-module (`wren-dap`)

`setBreakpoints` (reader thread):
- Read `arguments.source.path`; derive `module = file_stem(path)`.
- `registry.record(module, canonical(path))` so `stackTrace` can resolve the
  source even before the module loads (VS Code sends breakpoints before imports
  run).
- Build a `HashMap<i32, BreakpointSpec>` for this file (line → spec, reusing the
  Phase 7 condition/logMessage/plain logic).
- `breakpoints.set_for_module(module, lines)`.
- Respond `verified: true` per breakpoint (as today). A breakpoint in a file that
  is never imported simply never fires; it is still reported verified (matches the
  current optimistic behavior; refining to `verified:false` until bound is a
  future enhancement).

## Component 4 — stackTrace source attribution (`wren-dap`)

The driver's `stackTrace` arm maps each `FrameInfo` to a DAP frame with a
`source`:
- `module = frame.module`; `path = registry.path_for(&module)`.
- If `path` is `Some`, emit `source: { name: "<module>.wren", path }`; else emit
  `source: { name: "<module>" }` (name-only; e.g. core frames).
- `line`/`column`/`name` unchanged.

This makes VS Code open and highlight the correct file for each frame.

## Error handling

- A module that fails to load (missing file) → the VM raises an import runtime
  error, surfaced through the existing Phase 8 exception path; the loader returns
  `None`.
- A breakpoint whose module never loads → never fires (no error).
- `shimDebugFrameModule` on the core module (no name) → `""`; such frames key
  under `""` (never matched by a real breakpoint) and get a name-only `source`.
- `registry.path_for` miss → name-only `source` (no crash).

## Testing strategy

- **Core unit (feature-gated):**
  - a main module that `import`s a `lib` module (the test supplies a
    `load_module_fn` returning `lib`'s source); a breakpoint set under module
    `lib` stops at the expected line, and the innermost `FrameInfo.module` is
    `"lib"`;
  - a single-module (`main`) program with a `from_lines` breakpoint still stops
    (back-compat);
  - `set_for_module` replaces one module's breakpoints without disturbing
    another's.
- **wren-dap e2e:** two fixtures — `multi_main.wren` (`import "multi_helper"` and
  call into it) and `multi_helper.wren`. `setBreakpoints` on the helper file →
  launch → a `stopped` event, and a `stackTrace` whose top frame has
  `source.path` ending in `multi_helper.wren`. A breakpoint in the main file is
  unaffected by the helper's `setBreakpoints` (per-module replacement).
- **Regression:** full `cargo test --workspace` (feature off, byte-identical) +
  feature-on green; all Phase 1–8 single-module unit + e2e tests pass unchanged.

## Documented limitation

Breakpoints are keyed by file **stem**, so two files with the same basename in
different directories collide (`a/util.wren` and `b/util.wren` both key under
`util`). This is acceptable for flat projects (the common case). The
canonical-absolute-path identity (with deferred binding) is a future enhancement
if multi-directory projects need it.

## Open risks

- **`launch`-time loader vs. CLI parity:** the DAP loader must resolve imports the
  same way the CLI does (importer-relative) so module names match what the user
  expects; the plan copies the CLI's resolution logic rather than inventing a new
  scheme.
- **Module name vs. stem divergence:** for a flat project `import "utils"` →
  module `"utils"` = stem; subdirectory imports (`import "lib/helpers"`) would
  produce a name that is not the bare stem, so a breakpoint on `helpers.wren`
  (stem `helpers`) would not match module `lib/helpers`. Documented under the stem
  limitation; flat layouts are unaffected.
- **`CWrenVm` loader API on the VM thread:** the resolve/load closures run on the
  VM thread and write into the shared registry (`Arc<Mutex>`); the lock is taken
  briefly during load only, never across a parked stop, so no deadlock with the
  hook.
