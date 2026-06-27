# VM Debugger — Phase 5 Implementation Plan (rich state inspection)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a Module-variables scope and expandable lists/maps/instances (with real instance field names) to the debugger's variable inspection, surfaced over DAP.

**Architecture:** A `debug_classfields` compiler pipeline (mirrors `debug_locals`, keyed by class name) emits instance field names. The debug core gains a per-stop `variablesReference` table (`Locals`/`Module`/`Object` targets) and `scopes`/`variables` commands that read live state via new C shims; a C `Value` crosses the FFI as an opaque `u64` handle (valid while parked — `WREN_NAN_TAGGING` makes `Value` a `uint64_t`). The `wren-dap` driver forwards refs verbatim.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), C (`csrc/shim.c`), FFI, serde_json.

## Global Constraints

- All debug runtime code behind the `debug` cargo feature. `debug_classfields` emission is gated on the feature AND `debug::is_attached()` (like `debug_locals`); default and non-attached builds emit nothing and are byte-identical.
- All C-state reads on the VM thread inside the parked hook; no interpreter re-entry (classify with `IS_*`, render with the leaf renderer + `wrenGetClass`).
- A C `Value` crosses the FFI **only as a `u64` handle**, valid solely while the VM is parked. Never dereference a `Value` in Rust. (`WREN_NAN_TAGGING` is 1 in this build, so `Value` is `uint64_t`; the shims use `uint64_t`.)
- The per-stop reference table resets at each stop (cached handles are pause-scoped).
- The debug core owns the whole `variablesReference` space; the DAP driver forwards refs unchanged.
- No new dependencies (`wren-core` std-only).

---

## File Structure

- `crates/wren-core/src/compiler/types.rs` — `DebugClass` type.
- `crates/wren-core/src/compiler/codegen_class.rs` — collect `(class_name, fields)` when attached.
- `crates/wren-core/src/compiler/mod.rs` — `Compiler.debug_classes`; `compile()` returns it (5-tuple).
- `crates/wren-core/src/vm/mod.rs` — register class fields at load; update `Compiler::compile` call sites.
- `crates/wren-core/csrc/shim.{c,h}` — `shimDebugRenderValue`, `shimDebugSlotValue`, module-var shims, value-kind + list/map/instance enumeration shims.
- `crates/wren-core/src/vm/ffi.rs` — gated externs for the new shims.
- `crates/wren-core/src/vm/debug.rs` — `CLASS_FIELDS` registry; `Variable`/`Scope`; `RefTarget` + ref table; `Scopes`/`Variables` commands; remove `Locals`.
- `crates/wren-core/src/vm/mod.rs` (re-exports) — `Scope`, `Variable`.
- `crates/wren-dap/src/session.rs` — rework `Scopes`/`Variables` to forward to the core.
- Tests: `debug.rs`, `compiler/tests.rs`, `crates/wren-dap/tests/dap_e2e.rs`, `crates/wren-core/tests/debug_phase2.rs` (migrate the `locals`-based test).

---

## Task 1: `debug_classfields` — compiler emits instance field names

**Files:**
- Modify: `crates/wren-core/src/compiler/types.rs` (`DebugClass`)
- Modify: `crates/wren-core/src/compiler/mod.rs` (`Compiler.debug_classes`, `compile()` 5-tuple)
- Modify: `crates/wren-core/src/compiler/codegen_class.rs` (collect on class completion)
- Modify: `crates/wren-core/src/vm/mod.rs` (register at load; update callers)
- Modify: `crates/wren-core/src/vm/debug.rs` (`CLASS_FIELDS` + `register_class_fields`)
- Test: `crates/wren-core/src/compiler/tests.rs`

**Interfaces:**
- Produces: `pub struct DebugClass { pub name: String, pub fields: Vec<String> }`; `Compiler::compile(...) -> WrenResult<(Vec<Instruction>, Vec<Value>, Vec<Span>, Vec<DebugLocal>, Vec<DebugClass>)>` (5-tuple); `debug::register_class_fields(classes: Vec<DebugClass>)`; thread-local `CLASS_FIELDS: HashMap<String, Vec<String>>`.

- [ ] **Step 1: Write the failing test**

In `crates/wren-core/src/compiler/tests.rs`:

```rust
    #[cfg(feature = "debug")]
    #[test]
    fn emits_class_field_names_when_attached() {
        use crate::vm::debug::{install, uninstall, DebugSession};
        use std::collections::HashSet;

        let (_session, hook) = DebugSession::new(HashSet::new());
        install(hook);

        let ctx = TestContext::new();
        let src = "class Point {\n  construct new(x, y) { _x = x\n _y = y }\n}\n";
        let (_i, _c, _s, _locals, classes) =
            crate::compiler::Compiler::compile(&ctx, src).unwrap();

        uninstall();

        let point = classes.iter().find(|c| c.name == "Point").expect("Point class emitted");
        assert!(point.fields.contains(&"x".to_string()), "fields: {:?}", point.fields);
        assert!(point.fields.contains(&"y".to_string()), "fields: {:?}", point.fields);
    }
```

(Wren stores fields by the bare name; `_x` resolves to field `x`. Confirm against the actual `ClassInfo.fields` content when running — if the names retain the leading underscore, assert on the actual stored form.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug compiler::tests::emits_class_field_names_when_attached`
Expected: FAIL to compile — `compile` returns a 4-tuple; `DebugClass` missing.

- [ ] **Step 3: Add `DebugClass`**

In `crates/wren-core/src/compiler/types.rs`:

```rust
/// Debug info for one class: its name and field names (by slot index).
#[derive(Debug, Clone)]
pub struct DebugClass {
    pub name: String,
    pub fields: Vec<String>,
}
```

- [ ] **Step 4: Collect classes in the compiler**

In `crates/wren-core/src/compiler/mod.rs`, add an unconditional field to `Compiler` (NOT to `CompilerState` — it accumulates module-wide, not per-function), initialized in `Compiler::new`:

```rust
    pub(crate) debug_classes: Vec<crate::compiler::types::DebugClass>,
```

In `crates/wren-core/src/compiler/codegen_class.rs`, right after the field count is known (the `field_count`/`Class` instruction block near line 101–105), capture the class when attached. The class name is available where the class is being compiled (the same place the `Class` instruction was emitted — use the class's name string; `enclosing_class` holds the `ClassInfo` with `.fields`):

```rust
        #[cfg(feature = "debug")]
        {
            if crate::vm::debug::is_attached() {
                if let Some(class_info) = self.enclosing_class.as_ref() {
                    let fields = class_info.borrow().fields.clone();
                    self.debug_classes.push(crate::compiler::types::DebugClass {
                        name: class_name.clone(),
                        fields,
                    });
                }
            }
        }
```

(Use whatever local holds the class's name at that point — the codegen has it from the class AST node. If the name isn't in scope there, capture it at the top of the class-compilation function and reuse.)

- [ ] **Step 5: Return classes from `compile()`**

In `Compiler::compile`, change the return type to the 5-tuple and add `core::mem::take(&mut compiler.debug_classes)` as the 5th element of the final `Ok((...))`. Update the return type annotation to include `Vec<crate::compiler::types::DebugClass>`.

- [ ] **Step 6: Register at load + update `Compiler::compile` callers**

In `crates/wren-core/src/vm/debug.rs`, add the registry near `DEBUG_INFO`:

```rust
use crate::compiler::types::DebugClass;

thread_local! {
    static CLASS_FIELDS: RefCell<HashMap<String, Vec<String>>> = RefCell::new(HashMap::new());
}

/// Register class field-name debug info (keyed by class name).
pub(crate) fn register_class_fields(classes: Vec<DebugClass>) {
    CLASS_FIELDS.with(|c| {
        let mut map = c.borrow_mut();
        for class in classes {
            map.insert(class.name, class.fields);
        }
    });
}

/// Field names for a class, if registered.
pub(crate) fn class_fields(name: &str) -> Option<Vec<String>> {
    CLASS_FIELDS.with(|c| c.borrow().get(name).cloned())
}
```

Clear it in `uninstall` alongside `DEBUG_INFO`:

```rust
    CLASS_FIELDS.with(|c| c.borrow_mut().clear());
```

In `crates/wren-core/src/vm/mod.rs`, update every `Compiler::compile` caller to destructure the 5th element. In `interpret` (the `let (instructions, constants, spans, debug_locals) = Compiler::compile(...)` site, line ~792), change to `..., debug_locals, debug_classes)` and after building the `ObjFunction`, register:

```rust
        #[cfg(feature = "debug")]
        crate::vm::debug::register_class_fields(debug_classes);
```

The other caller (line ~333, `compile_module_trampoline`) gets `, _debug_classes` (or registers them too — registering is harmless). Update the compiler-test caller(s) accordingly (the Task-1 test uses the 5-tuple).

- [ ] **Step 7: Run the test to verify it passes**

Run: `cargo test -p wren-core --features debug compiler::tests::emits_class_field_names_when_attached`
Expected: PASS.

- [ ] **Step 8: No regression**

Run: `cargo build -p wren-core` (feature off)
Run: `cargo test -p wren-core` (default suite)
Run: `cargo test -p wren-core --features debug compiler::`
Expected: all PASS / clean (empty `debug_classes` when not attached → no bytecode/behavior change).

- [ ] **Step 9: Commit**

```bash
git add crates/wren-core/src/compiler crates/wren-core/src/vm/mod.rs crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): compiler emits instance field names (debug_classfields)"
```

---

## Task 2: Value-as-u64 boundary + generalized renderer

**Files:**
- Modify: `crates/wren-core/csrc/shim.{c,h}` (`shimDebugRenderValue`, `shimDebugSlotValue`; refactor `shimDebugRenderSlot`)
- Modify: `crates/wren-core/src/vm/ffi.rs` (gated externs)
- Test: `crates/wren-core/src/vm/debug.rs` tests (render a local's value via its handle)

**Interfaces:**
- Produces (C): `const char* shimDebugRenderValue(WrenVM* vm, uint64_t value)`; `uint64_t shimDebugSlotValue(ObjFiber* fiber, int index, int slot)` (the raw `Value` of a frame's local slot, or `0`/NULL-equivalent if OOB). `shimDebugRenderSlot` now delegates to `shimDebugRenderValue`.
- Produces (Rust): gated externs `shimDebugRenderValue(*mut WrenVM, u64) -> *const c_char`, `shimDebugSlotValue(*mut ObjFiber, c_int, c_int) -> u64`.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests (a hook installs, breakpoint stops, then a test-only path reads a local's value handle and renders it). Since `collect_locals`/the trampoline are internal, expose a tiny test helper or assert via the (existing) variables path is not yet built — so test the round-trip through a temporary direct call. Simplest: assert that rendering the value handle of a known numeric local yields `"1"`. Add this test that drives a stop and, inside a custom hook closure, is awkward; instead, test at the integration boundary in Task 3. **For Task 2, write a focused C-behavior test via a Rust unit that calls the renderer on values obtained from a running stop**:

```rust
    #[test]
    fn renders_a_local_value_through_its_handle() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint at line 2; local `a` = 1 is in scope on line 2's stop frame.
        let (session, hook) = DebugSession::new(HashSet::from([2]));
        let rendered = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let probe = rendered.clone();
        // Use the public scopes/variables once available; for now, drive via a
        // breakpoint + the value/render shims through a small test entry point.
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2");
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(2));
        // Pull the first local's rendered value through the new shims via the
        // debug API added here (see Step 3's `render_first_local` test hook).
        *probe.lock().unwrap() = crate::vm::debug::test_render_first_local(&session);
        session.resume();
        assert!(handle.join().unwrap());
        assert_eq!(*rendered.lock().unwrap(), "1");
    }
```

To support this without exposing internals broadly, add a `#[cfg(test)]`-only command path. **Simpler and cleaner: fold Task 2's verification into Task 3** (where `variables` exercises the renderer end-to-end). If you keep a Task-2 test, add a `#[cfg(test)] pub(crate) fn test_render_first_local(&DebugSession) -> String` that sends a one-off command reading the top frame's slot-0-user-local value via `shimDebugSlotValue` + `shimDebugRenderValue`. If that proves heavy, mark Task 2 as infrastructure verified by Task 3's tests and assert here only that the crate compiles + existing locals test still passes.

(Implementer note: prefer the lightweight path — Task 3 provides real coverage. Do not over-engineer a test hook.)

- [ ] **Step 2: Refactor the renderer + add the value/slot shims (C)**

In `crates/wren-core/csrc/shim.c`, extract the value-classification body of `shimDebugRenderSlot` into:

```c
const char* shimDebugRenderValue(WrenVM* vm, uint64_t value)
{
    static _Thread_local char buf[256];
    Value v = (Value)value;
    if (IS_NULL(v))        snprintf(buf, sizeof buf, "null");
    else if (IS_BOOL(v))   snprintf(buf, sizeof buf, "%s", (v == TRUE_VAL) ? "true" : "false");
    else if (IS_NUM(v))    snprintf(buf, sizeof buf, "%.14g", AS_NUM(v));
    else if (IS_STRING(v)) snprintf(buf, sizeof buf, "\"%s\"", AS_CSTRING(v));
    else
    {
        ObjClass* cls = wrenGetClass(vm, v);
        const char* name = (cls != NULL && cls->name != NULL) ? cls->name->value : "object";
        snprintf(buf, sizeof buf, "[%s]", name);
    }
    return buf;
}
```

Rewrite `shimDebugRenderSlot` to read the slot then delegate (preserving its bounds checks):

```c
const char* shimDebugRenderSlot(WrenVM* vm, ObjFiber* fiber, int index, int slot)
{
    static _Thread_local char empty[1];
    empty[0] = '\0';
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return empty;
    CallFrame* frame = &fiber->frames[index];
    ObjFn* fn = frame->closure->fn;
    if (slot < 0 || slot >= fn->maxSlots) return empty;
    return shimDebugRenderValue(vm, (uint64_t)frame->stackStart[slot]);
}

uint64_t shimDebugSlotValue(ObjFiber* fiber, int index, int slot)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return (uint64_t)NULL_VAL;
    CallFrame* frame = &fiber->frames[index];
    ObjFn* fn = frame->closure->fn;
    if (slot < 0 || slot >= fn->maxSlots) return (uint64_t)NULL_VAL;
    return (uint64_t)frame->stackStart[slot];
}
```

Declare both in `shim.h`.

- [ ] **Step 3: Add the FFI declarations**

In `crates/wren-core/src/vm/ffi.rs` (gated `debug` extern block):

```rust
    pub fn shimDebugRenderValue(vm: *mut WrenVM, value: u64) -> *const c_char;
    pub fn shimDebugSlotValue(fiber: *mut ObjFiber, index: c_int, slot: c_int) -> u64;
```

- [ ] **Step 4: Run tests + feature-off build**

Run: `cargo test -p wren-core --features debug debug::` (existing tests still pass; the renderer refactor is behavior-preserving for the slot path)
Run: `cargo build -p wren-core`
Expected: PASS / clean.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-core/csrc/shim.c crates/wren-core/csrc/shim.h crates/wren-core/src/vm/ffi.rs crates/wren-core/src/vm/debug.rs
git commit -m "feat(debug): render arbitrary Value handles (u64 FFI boundary)"
```

---

## Task 3: `VarRefTable` + `scopes`/`variables` (Locals + Module, flat)

**Files:**
- Modify: `crates/wren-core/csrc/shim.{c,h}` + `ffi.rs` (module-var shims)
- Modify: `crates/wren-core/src/vm/debug.rs` (types, ref table, commands, scopes/variables; remove `Locals`)
- Modify: `crates/wren-core/src/vm/mod.rs` (re-export `Scope`/`Variable`)
- Modify: `crates/wren-dap/src/session.rs` (rework `Scopes`/`Variables`)
- Modify: `crates/wren-core/tests/debug_phase2.rs` (migrate the `locals` test)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: `pub struct Variable { pub name: String, pub value: String, pub var_ref: i64 }`; `pub struct Scope { pub name: String, pub var_ref: i64 }`; `DebugSession::scopes(frame_index: i32) -> Vec<Scope>`; `DebugSession::variables(var_ref: i64) -> Vec<Variable>`. Removes `DebugSession::locals` and `LocalVar`.
- Produces (C): `int shimDebugModuleVarCount(ObjFiber*, int index)`; `const char* shimDebugModuleVarName(ObjFiber*, int index, int i)`; `uint64_t shimDebugModuleVarValue(ObjFiber*, int index, int i)`.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests:

```rust
    #[test]
    fn scopes_list_locals_and_module() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Module var `g`, a block with local `a`; breakpoint inside the block.
        let src = "var g = 7\n{\n  var a = 1\n  System.print(a)\n}\n";
        let (session, hook) = DebugSession::new(HashSet::from([4]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(4));
        let scopes = session.scopes(0);
        let names: Vec<&str> = scopes.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Locals", "Module"]);

        let locals_ref = scopes[0].var_ref;
        let locals = session.variables(locals_ref);
        assert!(locals.iter().any(|v| v.name == "a" && v.value == "1"));

        let module_ref = scopes[1].var_ref;
        let module = session.variables(module_ref);
        assert!(module.iter().any(|v| v.name == "g" && v.value == "7"));

        session.resume();
        assert!(handle.join().unwrap());
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::scopes_list_locals_and_module`
Expected: FAIL — `scopes`/`variables` missing.

- [ ] **Step 3: Module-var shims (C + ffi)**

In `shim.c` (a frame's `ObjFn`'s module holds the module variables):

```c
int shimDebugModuleVarCount(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return 0;
    ObjModule* module = fiber->frames[index].closure->fn->module;
    return module == NULL ? 0 : (int)module->variables.count;
}

const char* shimDebugModuleVarName(ObjFiber* fiber, int index, int i)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || i < 0 || i >= (int)module->variableNames.count) return "";
    ObjString* name = module->variableNames.data[i];
    return name == NULL ? "" : name->value;
}

uint64_t shimDebugModuleVarValue(ObjFiber* fiber, int index, int i)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return (uint64_t)NULL_VAL;
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || i < 0 || i >= (int)module->variables.count) return (uint64_t)NULL_VAL;
    return (uint64_t)module->variables.data[i];
}
```

Declare in `shim.h`; add gated externs in `ffi.rs`:

```rust
    pub fn shimDebugModuleVarCount(fiber: *mut ObjFiber, index: c_int) -> c_int;
    pub fn shimDebugModuleVarName(fiber: *mut ObjFiber, index: c_int, i: c_int) -> *const c_char;
    pub fn shimDebugModuleVarValue(fiber: *mut ObjFiber, index: c_int, i: c_int) -> u64;
```

- [ ] **Step 4: Types + ref table + commands (debug.rs)**

Replace `LocalVar` with `Variable`, add `Scope`, and add the ref table to `DebugHook`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable { pub name: String, pub value: String, pub var_ref: i64 }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope { pub name: String, pub var_ref: i64 }

enum RefTarget { Locals { frame: i32 }, Module { frame: i32 }, Object { value: u64 } }
```

Add to `DebugHook`: `ref_table: HashMap<i64, RefTarget>` and `next_ref: i64` (init empty / `1` in `new_with_breakpoints`). Reset them at the start of each stop (in the trampoline, right before sending `Stopped`):

```rust
        hook.ref_table.clear();
        hook.next_ref = 1;
```

Replace the `DebugCommand::Locals { frame_index }` variant with:

```rust
    Scopes { frame_index: i32 },
    Variables { var_ref: i64 },
```

and `DebugEvent::Locals(...)` with `Scopes(Vec<Scope>)` and `Variables(Vec<Variable>)`.

Controller methods (replace `locals`):

```rust
    pub fn scopes(&self, frame_index: i32) -> Vec<Scope> {
        let _ = self.cmd_tx.send(DebugCommand::Scopes { frame_index });
        match self.event_rx.recv() { Ok(DebugEvent::Scopes(s)) => s, _ => Vec::new() }
    }

    pub fn variables(&self, var_ref: i64) -> Vec<Variable> {
        let _ = self.cmd_tx.send(DebugCommand::Variables { var_ref });
        match self.event_rx.recv() { Ok(DebugEvent::Variables(v)) => v, _ => Vec::new() }
    }
```

Service them in the trampoline command loop (replacing the `Locals` arm):

```rust
                Ok(DebugCommand::Scopes { frame_index }) => {
                    let scopes = build_scopes(hook, frame_index);
                    let _ = hook.event_tx.send(DebugEvent::Scopes(scopes));
                }
                Ok(DebugCommand::Variables { var_ref }) => {
                    let vars = build_variables(vm, fiber, hook, var_ref);
                    let _ = hook.event_tx.send(DebugEvent::Variables(vars));
                }
```

Add helpers. `build_scopes` allocates two refs:

```rust
fn alloc_ref(hook: &mut DebugHook, target: RefTarget) -> i64 {
    let r = hook.next_ref;
    hook.next_ref += 1;
    hook.ref_table.insert(r, target);
    r
}

fn build_scopes(hook: &mut DebugHook, frame: i32) -> Vec<Scope> {
    vec![
        Scope { name: "Locals".into(),  var_ref: alloc_ref(hook, RefTarget::Locals { frame }) },
        Scope { name: "Module".into(),  var_ref: alloc_ref(hook, RefTarget::Module { frame }) },
    ]
}
```

`build_variables` dispatches on the ref target. For Task 3 it handles `Locals` and `Module` only; **all produced variables are leaves (`var_ref: 0`)** — expandability is added in Task 4:

```rust
fn build_variables(vm: *mut WrenVM, fiber: *mut ObjFiber, hook: &mut DebugHook, var_ref: i64) -> Vec<Variable> {
    let target = match hook.ref_table.get(&var_ref) {
        Some(RefTarget::Locals { frame }) => Target::Locals(*frame),
        Some(RefTarget::Module { frame }) => Target::Module(*frame),
        Some(RefTarget::Object { value }) => Target::Object(*value),
        None => return Vec::new(),
    };
    match target {
        Target::Locals(frame) => locals_of(vm, fiber, frame),
        Target::Module(frame) => module_of(vm, fiber, frame),
        Target::Object(_value) => Vec::new(), // filled in Task 4
    }
}
```

where `Target` is a tiny local copy enum (to drop the borrow on `hook` before reading), and:

```rust
fn locals_of(vm: *mut WrenVM, fiber: *mut ObjFiber, frame_index: i32) -> Vec<Variable> {
    // Same frame/ip/DebugInfo filtering as the old collect_locals, but read each
    // value as a u64 handle and render it; var_ref = 0 for now.
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count { return Vec::new(); }
    let raw = count - 1 - frame_index;
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 { return Vec::new(); }
    let ip = ip as u32;
    DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let Some(locals) = map.get(&fn_ptr) else { return Vec::new() };
        locals.iter().filter(|l| ip >= l.start && ip < l.end).map(|l| {
            let value = unsafe { ffi::shimDebugSlotValue(fiber, raw, l.slot as c_int) };
            let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
            Variable { name: l.name.clone(), value: cstr(s), var_ref: 0 }
        }).collect()
    })
}

fn module_of(vm: *mut WrenVM, fiber: *mut ObjFiber, frame_index: i32) -> Vec<Variable> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count { return Vec::new(); }
    let raw = count - 1 - frame_index;
    let n = unsafe { ffi::shimDebugModuleVarCount(fiber, raw) };
    (0..n).map(|i| {
        let name = unsafe { ffi::shimDebugModuleVarName(fiber, raw, i) };
        let value = unsafe { ffi::shimDebugModuleVarValue(fiber, raw, i) };
        let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
        Variable { name: cstr(name), value: cstr(s), var_ref: 0 }
    }).collect()
}
```

Add a `cstr(ptr) -> String` helper (CStr copy, empty on null). Remove the old `collect_locals` and the `Locals`/`LocalVar` machinery. The trampoline's `Variables`/`Scopes` arms borrow `hook` mutably to alloc refs — structure `build_variables` to read the target out (copying the small enum) before calling the value-reading helpers so there's no aliasing of `hook` while the helpers run (they don't touch `hook`).

- [ ] **Step 5: Re-export + migrate consumers**

In `crates/wren-core/src/vm/mod.rs`, change the gated re-export from `LocalVar` to `Scope, Variable`:

```rust
#[cfg(feature = "debug")]
pub use self::debug::{Breakpoints, DebugSession, FrameInfo, Scope, Variable};
```

In `crates/wren-dap/src/session.rs`, rework the two arms:

```rust
                DriverCommand::Scopes { request } => {
                    let frame_id = request["arguments"]["frameId"].as_i64().unwrap_or(0) as i32;
                    let scopes = session.as_ref().map(|s| s.scopes(frame_id)).unwrap_or_default();
                    let arr: Vec<Value> = scopes.iter().map(|sc| json!({
                        "name": sc.name, "variablesReference": sc.var_ref, "expensive": false
                    })).collect();
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({ "scopes": arr })));
                }
                DriverCommand::Variables { request } => {
                    let reference = request["arguments"]["variablesReference"].as_i64().unwrap_or(0);
                    let vars = session.as_ref().map(|s| s.variables(reference)).unwrap_or_default();
                    let arr: Vec<Value> = vars.iter().map(|v| json!({
                        "name": v.name, "value": v.value, "variablesReference": v.var_ref
                    })).collect();
                    write(&writer, &crate::protocol::response_with_seq(&seq, &request, json!({ "variables": arr })));
                }
```

In `crates/wren-core/tests/debug_phase2.rs`, migrate the `locals`-based assertion (`session.locals(0)`) to the scopes/variables flow: `let s = session.scopes(0); let vars = session.variables(s[0].var_ref);` then assert the same names/values.

- [ ] **Step 6: Run the test + migrate + regression**

Run: `cargo test -p wren-core --features debug debug::tests::scopes_list_locals_and_module`
Run: `cargo test -p wren-core --features debug debug::` (all debug unit tests; the migrated ones pass)
Run: `cargo test -p wren-core --features debug --test debug_phase2`
Run: `cargo test -p wren-dap --test dap_e2e` (DAP scopes/variables still work — the variable values still resolve; varRefs now come from the core)
Run: `cargo build -p wren-core` (feature off)
Expected: all PASS / clean.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core crates/wren-dap
git commit -m "feat(debug): scopes + module variables via core-owned variablesReference"
```

---

## Task 4: Structured expansion (lists / maps / instances)

**Files:**
- Modify: `crates/wren-core/csrc/shim.{c,h}` + `ffi.rs` (value-kind + enumeration shims)
- Modify: `crates/wren-core/src/vm/debug.rs` (expandability + `Object` enumeration)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces (C): `int shimDebugValueKind(WrenVM* vm, uint64_t value)` (0=leaf, 1=list, 2=map, 3=instance); `int shimDebugListLen(uint64_t)`, `uint64_t shimDebugListAt(uint64_t, int)`; `int shimDebugMapCapacity(uint64_t)`, `int shimDebugMapEntryInUse(uint64_t, int)`, `uint64_t shimDebugMapEntryKey(uint64_t, int)`, `uint64_t shimDebugMapEntryValue(uint64_t, int)`; `const char* shimDebugInstanceClassName(WrenVM*, uint64_t)`, `int shimDebugInstanceFieldCount(uint64_t)`, `uint64_t shimDebugInstanceFieldAt(uint64_t, int)`.
- Produces (Rust): expandable variables get `var_ref > 0` (an `Object` ref); `variables(objectRef)` enumerates children.

- [ ] **Step 1: Write the failing test**

Add to `debug.rs` tests:

```rust
    #[test]
    fn expands_list_map_and_instance() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
class Point {
  construct new(x, y) { _x = x
 _y = y }
}
{
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(list)
}
";
        // Breakpoint at the System.print line (inside the block, list+p in scope).
        let (session, hook) = DebugSession::new(HashSet::from([8]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(8));
        let locals = session.variables(session.scopes(0)[0].var_ref);

        let list = locals.iter().find(|v| v.name == "list").expect("list local");
        assert!(list.var_ref > 0, "list should be expandable");
        let elems = session.variables(list.var_ref);
        assert_eq!(elems.iter().map(|e| e.value.as_str()).collect::<Vec<_>>(), vec!["10", "20"]);

        let p = locals.iter().find(|v| v.name == "p").expect("p local");
        assert!(p.var_ref > 0, "instance should be expandable");
        let fields = session.variables(p.var_ref);
        assert!(fields.iter().any(|f| f.name == "x" && f.value == "1"));
        assert!(fields.iter().any(|f| f.name == "y" && f.value == "2"));

        session.resume();
        assert!(handle.join().unwrap());
    }
```

(Confirm the breakpoint line against the actual source layout; adjust the line number to the `System.print(list)` line.)

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug debug::tests::expands_list_map_and_instance`
Expected: FAIL — expandable values currently report `var_ref: 0`.

- [ ] **Step 3: Enumeration shims (C + ffi)**

In `shim.c`, add (using `IS_LIST`/`AS_LIST`, `IS_MAP`/`AS_MAP`, `IS_INSTANCE`/`AS_INSTANCE`, `IS_UNDEFINED` — confirm the exact macro names in `wren_value.h`):

```c
int shimDebugValueKind(WrenVM* vm, uint64_t value)
{
    Value v = (Value)value;
    if (IS_LIST(v))     return 1;
    if (IS_MAP(v))      return 2;
    if (IS_INSTANCE(v)) return 3;
    (void)vm;
    return 0;
}

int shimDebugListLen(uint64_t value)      { return (int)AS_LIST((Value)value)->elements.count; }
uint64_t shimDebugListAt(uint64_t value, int i)
{
    ObjList* list = AS_LIST((Value)value);
    if (i < 0 || i >= (int)list->elements.count) return (uint64_t)NULL_VAL;
    return (uint64_t)list->elements.data[i];
}

int shimDebugMapCapacity(uint64_t value)  { return (int)AS_MAP((Value)value)->capacity; }
int shimDebugMapEntryInUse(uint64_t value, int i)
{
    ObjMap* map = AS_MAP((Value)value);
    if (i < 0 || i >= (int)map->capacity) return 0;
    return IS_UNDEFINED(map->entries[i].key) ? 0 : 1;
}
uint64_t shimDebugMapEntryKey(uint64_t value, int i)   { return (uint64_t)AS_MAP((Value)value)->entries[i].key; }
uint64_t shimDebugMapEntryValue(uint64_t value, int i) { return (uint64_t)AS_MAP((Value)value)->entries[i].value; }

const char* shimDebugInstanceClassName(WrenVM* vm, uint64_t value)
{
    ObjClass* cls = wrenGetClass(vm, (Value)value);
    return (cls != NULL && cls->name != NULL) ? cls->name->value : "";
}
int shimDebugInstanceFieldCount(uint64_t value) { return AS_INSTANCE((Value)value)->obj.classObj->numFields; }
uint64_t shimDebugInstanceFieldAt(uint64_t value, int i)
{
    ObjInstance* inst = AS_INSTANCE((Value)value);
    if (i < 0 || i >= inst->obj.classObj->numFields) return (uint64_t)NULL_VAL;
    return (uint64_t)inst->fields[i];
}
```

Declare all in `shim.h`; add gated externs in `ffi.rs` (matching signatures, `u64`/`c_int`/`*const c_char`).

- [ ] **Step 4: Expandability + Object enumeration (debug.rs)**

Add a helper that decides a value's `var_ref` (allocating an `Object` ref when expandable with children):

```rust
fn value_ref(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> i64 {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    let has_children = match kind {
        1 => unsafe { ffi::shimDebugListLen(value) } > 0,
        2 => unsafe { ffi::shimDebugMapCapacity(value) } > 0, // refined: any in-use entry
        3 => unsafe { ffi::shimDebugInstanceFieldCount(value) } > 0,
        _ => false,
    };
    if has_children { alloc_ref(hook, RefTarget::Object { value }) } else { 0 }
}
```

(For maps, "has children" should reflect at least one in-use entry; either check `count > 0` via a `shimDebugMapCount` you add, or scan `EntryInUse`. Prefer adding a `shimDebugMapCount(uint64_t)->int` returning `map->count` and using it both for `has_children` and to know there are entries.)

Update `locals_of` and `module_of` to set `var_ref: value_ref(vm, hook, value)` instead of `0` (they need `&mut hook` — restructure so the value-reading loop can allocate refs; collect `(name, value_handle)` first while reading C state, then allocate refs in a second pass that touches `hook`).

Implement the `Object` arm of `build_variables`:

```rust
fn object_children(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> Vec<Variable> {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    // Gather (name, child_value) pairs first (pure C reads), then allocate refs.
    let mut pairs: Vec<(String, u64)> = Vec::new();
    match kind {
        1 => { // list
            let n = unsafe { ffi::shimDebugListLen(value) };
            for i in 0..n {
                let cv = unsafe { ffi::shimDebugListAt(value, i) };
                pairs.push((format!("[{i}]"), cv));
            }
        }
        2 => { // map
            let cap = unsafe { ffi::shimDebugMapCapacity(value) };
            for i in 0..cap {
                if unsafe { ffi::shimDebugMapEntryInUse(value, i) } != 0 {
                    let k = unsafe { ffi::shimDebugMapEntryKey(value, i) };
                    let v = unsafe { ffi::shimDebugMapEntryValue(value, i) };
                    let key_s = cstr(unsafe { ffi::shimDebugRenderValue(vm, k) });
                    pairs.push((key_s, v));
                }
            }
        }
        3 => { // instance
            let class = cstr(unsafe { ffi::shimDebugInstanceClassName(vm, value) });
            let names = crate::vm::debug::class_fields(&class).unwrap_or_default();
            let n = unsafe { ffi::shimDebugInstanceFieldCount(value) };
            for i in 0..n {
                let name = names.get(i as usize).cloned().unwrap_or_else(|| format!("field {i}"));
                let cv = unsafe { ffi::shimDebugInstanceFieldAt(value, i) };
                pairs.push((name, cv));
            }
        }
        _ => {}
    }
    pairs.into_iter().map(|(name, cv)| {
        let rendered = cstr(unsafe { ffi::shimDebugRenderValue(vm, cv) });
        let var_ref = value_ref(vm, hook, cv);
        Variable { name, value: rendered, var_ref }
    }).collect()
}
```

Wire `object_children` into `build_variables`'s `Object` arm.

- [ ] **Step 5: Run the test + regression**

Run: `cargo test -p wren-core --features debug debug::tests::expands_list_map_and_instance`
Run: `cargo test -p wren-core --features debug debug::`
Run: `cargo build -p wren-core` (feature off)
Expected: PASS — list expands to `10,20`, instance to named `x=1, y=2`.

- [ ] **Step 6: Commit**

```bash
git add crates/wren-core/csrc crates/wren-core/src/vm
git commit -m "feat(debug): expandable lists, maps, and instances in the variables tree"
```

---

## Task 5: wren-dap e2e + docs

**Files:**
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`
- Test: the new e2e assertions

**Interfaces:** consumes the core scopes/variables (Task 3) + expansion (Task 4) via the DAP driver (already reworked in Task 3).

- [ ] **Step 1: Write the failing e2e test**

Add to `crates/wren-dap/tests/dap_e2e.rs` a test that, at a stop, reads scopes (Locals + Module), then expands a list local and an instance local. Use a fixture written to the temp file:

```rust
#[test]
fn dap_expands_structured_variables() {
    // fixture: a class, a block with a list and an instance, breakpoint inside.
    // 1) initialize, setBreakpoints, configurationDone, launch
    // 2) wait stopped; stackTrace -> frameId; scopes(frameId) -> assert Locals+Module
    // 3) variables(localsRef) -> find `list` with variablesReference>0; variables(that) -> [10,20]
    // 4) find `p` with variablesReference>0; variables(that) -> fields x=1,y=2
    // 5) continue -> terminated
}
```

Implement it concretely using the existing in-memory `Pipe` harness (mirror `stack_scopes_variables_at_a_stop`): drive the JSON requests and assert the response shapes/values. Write the fixture program to a temp `.wren` file as the other tests do.

- [ ] **Step 2: Run to verify it fails, then implement**

Run: `cargo test -p wren-dap --test dap_e2e dap_expands_structured_variables`
Expected: initially FAIL while you iterate on the exact request/response sequence; PASS once the assertions match the adapter output. (The core capability exists after Tasks 3–4; this test exercises it over DAP. If a value/line is off, fix the assertion to the real output — do not weaken to a tautology.)

- [ ] **Step 3: Run the whole DAP suite + workspace**

Run: `cargo test -p wren-dap --test dap_e2e`
Run: `cargo test --workspace` (feature off — no regressions)
Run: `cargo test -p wren-core --features debug`
Expected: all PASS.

- [ ] **Step 4: Docs**

Update `crates/wren-dap/README.md` and `editors/vscode/README.md`: variable inspection now includes **module-level variables** and **expandable lists, maps, and instances (with field names)**. Note the remaining limitation: no `evaluate`/watch yet (Phase 6); map entries appear in hash-table order.

- [ ] **Step 5: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md
git commit -m "feat(dap): expandable structured variables + module scope (e2e + docs)"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — debug_classfields* → Task 1.
- *Value-as-u64 + generalized renderer* → Task 2.
- *Variable/Scope model + per-stop VarRefTable* → Task 3 (types, ref table, reset-per-stop).
- *Module scope* → Task 3 (`module_of` + module shims).
- *scopes/variables core-owned ref space; DAP forwards* → Task 3 (DAP rework).
- *Structured expansion (list/map/instance, named fields, recursive)* → Task 4.
- *Migrate locals() consumers* → Task 3 (DAP driver + debug_phase2 test).
- *Testing (unit, compiler, e2e, regression)* → Tasks 1–5.
- *Deferred (evaluate, conditional bp, etc.)* → not in any task (correct).

**Placeholder scan:** No TBD/TODO. Task 2's test step explicitly prefers folding verification into Task 3 (the renderer is infrastructure exercised end-to-end there) rather than over-building a test hook — a deliberate, justified call, not a placeholder. Every code step shows complete code or exact mirror instructions.

**Type consistency:** `DebugClass { name, fields }`, `Variable { name, value, var_ref }`, `Scope { name, var_ref }`, `RefTarget { Locals, Module, Object }`, `register_class_fields`/`class_fields`, the `shimDebug*` value/module/enumeration shim names, and `DebugSession::scopes`/`variables` are used consistently across tasks. `Value`=`u64` at every FFI crossing. `compile()` becomes a 5-tuple in Task 1 and all callers are updated there.

**Ordering:** Task 1 (field names) and Task 2 (value boundary) are independent infrastructure; Task 3 builds flat scopes/variables on both and migrates consumers (system stays green); Task 4 adds expansion (DAP unchanged, forwards refs); Task 5 proves it over DAP + docs. Each task ends green and independently reviewable.
