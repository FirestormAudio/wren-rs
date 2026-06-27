# Phase 5 — Rich state inspection (module variables + structured expansion)

**Date:** 2026-06-27
**Status:** Design approved, pending implementation plan
**Builds on:** Phases 1–4 (debug core + `wren-dap` + VS Code, latest merge `bc0adfc`).

## Goal

Let a debug session inspect program state richly: show module-level variables as
their own scope, and make lists, maps, and instances **expandable** in the
variables tree — drilling into nested state, with instances showing real field
names. Driven through the existing `DebugSession` API and surfaced over DAP.

## Roadmap context

Group **B** of the roadmap (A done in Phase 4). This phase does the "see all the
state, drill into it" half of B. **`evaluate`/watch is deferred to Phase 6**
(it needs expression compilation in a frame's context and unblocks Phase C's
conditional breakpoints). Order remains A → B(this) → C → D.

## Scope

In scope:
- A **Module** scope per frame, listing module-level variables.
- **Expandable variables**: lists (by index), maps (by key), and instances
  (by **named** field) become drill-down nodes in the variables tree, recursively.
- Instance field names emitted by the compiler (a `debug_locals`-style pipeline).

Out of scope (deferred):
- `evaluate` / watch / REPL (Phase 6).
- Conditional breakpoints, pause, exception-on-error (Phase C).
- Multi-file/module breakpoints, fibers-as-threads, attach (Phase D).
- Setting variable values from the client (`setVariable`).
- Stable map iteration order (entries are shown in internal hash-table order).

## Constraints

- All debug runtime code behind the `debug` cargo feature. The compiler
  field-name emission is gated on the feature AND on a debugger being attached
  (`debug::is_attached()`), exactly like `debug_locals` — so default builds and
  non-attached debug builds are byte-identical.
- All C-state reads happen on the VM thread inside the parked hook. Value
  rendering and child enumeration must NOT re-enter the interpreter (no method
  dispatch) — read C structs directly, classify with `IS_*`, render leaves with
  the Phase 2 renderer + `wrenGetClass(vm,v)->name`.
- `Value`/`Obj*` pointers cached across requests are valid only while the VM is
  parked (no GC runs during a pause); the reference table is reset on every
  resume.
- The DAP driver owns no variable-reference encoding; the debug core owns the
  whole `variablesReference` space.
- No new dependencies (std only in `wren-core`).

## Component 0 — Compiler field-name pipeline (`debug_classfields`)

The C VM's `ObjClass` keeps `numFields` + `name` but discards field names; the
Rust compiler's `ClassInfo.fields: Vec<String>` holds them by slot. Emit them,
keyed by class name (the runtime `ObjClass*` exposes `name`, so no need to
intercept runtime class creation):

- **Compiler:** when `#[cfg(feature = "debug")]` and `debug::is_attached()`, as
  each class finishes compiling, record `(class_name, fields.clone())`. Carry the
  list out of compilation (alongside `debug_locals`).
- **`ObjFunction`/serialize:** thread a `Vec<DebugClass { name: String, fields:
  Vec<String> }>` through (module-level; collected from all classes compiled in
  the run). `serialize` passes it through unchanged (class fields are names, not
  ip-ranges — no remap needed).
- **Registry:** `build_c_function_static` (or the load path) registers each into
  a thread-local `CLASS_FIELDS: RefCell<HashMap<String, Vec<String>>>`. Cleared
  on `uninstall` (like `DEBUG_INFO`).

Edge cases: a subclass's runtime `numFields` includes inherited fields; the
registry holds only the names the compiler saw for that class. When
`numFields > names.len()`, the extra trailing fields render as `field N`. Class
name collisions across modules are accepted (last registration wins) for this
phase.

## Component 1 — Value model + per-stop reference table (debug core)

New public types:

```rust
pub struct Variable { pub name: String, pub value: String, pub var_ref: i64 }
pub struct Scope { pub name: String, pub var_ref: i64 }
```

`var_ref == 0` means a leaf; `> 0` means expandable.

A per-stop **reference table** lives in the `DebugHook` (VM thread):

```rust
enum RefTarget { Locals { frame: i32 }, Module { frame: i32 }, Object { value: <C Value> } }
// next_ref: i64 counter (starts at 1); table: HashMap<i64, RefTarget>
```

`alloc(target) -> i64` hands out increasing refs. The table is **reset whenever
execution resumes** (on Continue/Step), because cached `Object` values are only
valid while parked. (A `Value` is `u64`/tagged; the table stores it by value;
the `Obj*` it points to is stable during the pause.)

## Component 2 — scopes / variables / expansion (debug core)

New commands serviced in the parked hook (VM thread), replacing the current
`Locals` command:

- `DebugSession::scopes(frame_index) -> Vec<Scope>` → `[ {name:"Locals",
  var_ref: alloc(Locals{frame})}, {name:"Module", var_ref: alloc(Module{frame})} ]`.
- `DebugSession::variables(var_ref) -> Vec<Variable>`:
  - **Locals{frame}**: the existing live-range-filtered locals (DebugInfo), each
    rendered; if a local's `Value` is an expandable list/map/instance, allocate
    an `Object` ref for it.
  - **Module{frame}**: read the frame fn's `ObjModule` variables/names via a new
    shim; render; expandable ones get an `Object` ref.
  - **Object{value}**: enumerate children by the value's type:
    - **list** → `name = "[i]"`, value = rendered element, for `i in 0..len`.
    - **map** → iterate `entries[0..capacity]`, skip `UNDEFINED_VAL` keys, `name
      = rendered key`, value = rendered value.
    - **instance** → for each field `i in 0..numFields`: `name` = the i-th name
      from `CLASS_FIELDS[class.name]` (or `"field i"`), value = rendered
      `fields[i]`.
  - Each child that is itself an expandable list/map/instance gets its own
    `Object` ref (recursive).

A helper decides expandability + child count for a `Value` (list len>0 / map
count>0 / instance numFields>0); leaves return `var_ref = 0`.

The existing `locals(frame_index) -> Vec<LocalVar>` API is replaced by `scopes` +
`variables`. Its consumers are migrated as part of this phase: the `wren-dap`
driver (Component 3) and the Phase 1/2 debug-core tests (the `locals`-based unit
test in `debug.rs` and the `debug_phase2.rs` integration test) are rewritten to
the scopes/variables flow. `LocalVar` is superseded by `Variable`.

New shims (VM-thread only, in `shim.c`): module var count/name/value (from a
frame's `ObjModule`); list length + element-at; map capacity + entry-at
(key+value, with an `is-undefined` check to skip empties); instance class-name +
numFields + field-at; plus a value-kind/child-count classifier. Each renders
leaf values with the existing `shimDebugRenderSlot`-style renderer (refactored so
it can render an arbitrary `Value`, not only a stack slot).

## Component 3 — DAP rework (`wren-dap`)

- `scopes` request → `DebugSession::scopes(frameId)` → return the scopes array
  (`name`, `variablesReference`, `expensive:false`).
- `variables` request → `DebugSession::variables(variablesReference)` → map each
  `Variable` to `{ name, value, variablesReference: var_ref }`. Expansion is
  recursive because the client re-requests child refs.

The driver no longer computes `frameId + 1`; it forwards the core's refs verbatim.
(`stackTrace` still supplies frame ids; `scopes(frameId)` maps a frame id to the
core's `scopes(frame_index)`.)

## Error handling

- A `variablesReference` the core doesn't recognize (e.g. a stale ref reused
  after resume) → empty variable list (no panic).
- A class with no registered field names → index-named fields (`field N`).
- A map mid-resize / tombstones → the `UNDEFINED_VAL` skip handles empties and
  tombstones (tombstone = key `UNDEFINED_VAL`), so only live entries appear.
- All new shims bounds-check indices and null pointers like the existing
  `shimDebug*` functions.

## Testing strategy

- **Debug-core unit (feature-gated):**
  - `scopes` returns `Locals` + `Module` for a stopped frame.
  - a local `var x = [10, 20]` → `var x` has `var_ref > 0`; expanding yields
    `[0]=10, [1]=20`.
  - a map local → expanding yields the right key→value children.
  - an instance local (a class with fields `a`, `b`) → expanding yields **named**
    fields `a`, `b` with values.
  - a module-level `var` appears in the Module scope.
  - nested expansion (a list of instances) resolves child refs.
  - refs reset across a resume (a ref from the previous stop yields empty).
- **Compiler unit:** `debug_classfields` emits `(class, [field names])` when
  attached.
- **wren-dap e2e:** extend the subprocess/in-memory tests: stop, read scopes
  (Locals+Module), expand a list variable, expand an instance to named fields.
- **Regression:** full `cargo test --workspace` (feature off) + `--features
  debug` green; emitting field names changes no bytecode (the gating invariant).

## Open risks

- **`Value` representation across the FFI:** the reference table stores a C
  `Value` (a `u64` under NaN-tagging, or a tagged struct otherwise). The shims
  must accept/return a `Value` by its FFI-stable representation. The plan must
  pin how a `Value` crosses the boundary (e.g. an opaque `u64` handle the C side
  reinterprets, valid only while parked) rather than dereferencing it in Rust.
- **Renderer refactor:** `shimDebugRenderSlot` currently renders `frame->
  stackStart[slot]`; it must be generalized to render an arbitrary `Value`
  (shared by locals, module vars, and all child enumerations) without behavior
  change for the existing slot path.
- **Inherited instance fields:** names cover compiler-known fields; inherited
  fields beyond them show as `field N`. Acceptable; full inheritance-aware names
  can come later.
- **Map order:** entries appear in hash-table slot order, not insertion order.
  Documented, acceptable.
