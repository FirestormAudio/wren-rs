# VM Debugger Phase 9 — multi-file / module breakpoints Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the debugger work across `import`ed Wren modules — multi-file programs run under the debugger, breakpoints fire in imported modules, and stack frames are attributed to their source file.

**Architecture:** Breakpoints become keyed by `(module_name, line)`; the hook reads the current frame's module name via a new read-only shim and matches per-module. The `wren-dap` launch installs a filesystem module loader (so imports run) and maintains a module-name↔absolute-path registry that `setBreakpoints` (path→name) and `stackTrace` (name→path, for per-frame `source`) consult. No C VM patch — only an always-compiled shim plus Rust/DAP changes.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), C FFI shim (`crates/wren-core/csrc/shim.c`), DAP over stdio.

## Global Constraints

- **No `build.rs`/`wren_vm.c` patch.** Phase 9 adds one always-compiled shim (`shimDebugFrameModule`) + Rust/DAP changes; feature-off builds stay byte-identical (the shim is an unused C function when `debug` is off; all callers are debug-gated Rust).
- All debug runtime code stays behind the `debug` feature.
- The hook runs in the parked-hook model on the VM thread; the new shim is a read-only struct read (no VM re-entry, no `Value` deref in Rust).
- `Breakpoints::from_lines(HashSet<i32>)` keeps working by keying under module `"main"`, so Phase 1–8 single-module tests are unaffected. `Breakpoints::new(HashSet<i32>)` and `new_with_*` signatures unchanged.
- Module identity is the file **stem** (documented limitation: same-basename files in different dirs collide).
- No new dependencies (`std::fs`/`std::path` only for the loader).

---

## File Structure

- `crates/wren-core/csrc/shim.c` + `shim.h` — `shimDebugFrameModule` (new).
- `crates/wren-core/src/vm/ffi.rs` — extern decl for the shim.
- `crates/wren-core/src/vm/debug.rs` — `FrameInfo.module`, `collect_frames`, the `Breakpoints` `(module,line)` model, the hook spec lookup.
- `crates/wren-dap/src/session.rs` — `ModuleRegistry`, the filesystem loader in `launch`, `spawn_driver` threading, the `stackTrace` `source` field.
- `crates/wren-dap/src/server.rs` — `setBreakpoints` per-module keying + registry recording; `ModuleRegistry` creation/threading.
- `crates/wren-dap/tests/dap_e2e.rs` + `crates/wren-dap/tests/fixtures/*.wren` — e2e tests + fixtures.
- `crates/wren-dap/README.md`, `editors/vscode/README.md` — docs.

---

## Task 1: frame→module shim + `FrameInfo.module` (additive, behavior-preserving)

**Files:**
- Modify: `crates/wren-core/csrc/shim.c`, `crates/wren-core/csrc/shim.h`
- Modify: `crates/wren-core/src/vm/ffi.rs`
- Modify: `crates/wren-core/src/vm/debug.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Produces: C `shimDebugFrameModule(ObjFiber*, int) -> const char*`; `FrameInfo { name, line, module }`; `collect_frames` populates `module`.

- [ ] **Step 1: Write the failing test**

```rust
    #[test]
    fn frame_info_carries_module_name() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "var a = 1\nvar b = 2\nvar c = 3\n";
        let bps = Breakpoints::new(HashSet::from([2]));
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let frames = session.stack_trace();
        assert!(!frames.is_empty());
        assert_eq!(frames[0].module, "main", "top frame module should be the program module");
        session.resume();
        handle.join().unwrap();
    }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-core --features debug --lib frame_info_carries_module_name`
Expected: FAIL — `FrameInfo` has no `module` field.

- [ ] **Step 3: Add the C shim**

In `crates/wren-core/csrc/shim.c`, add next to `shimDebugModuleVarName` (mirrors its `fn->module` access):

```c
// Module name of the function at frame `index`. Returns "" for the core module
// (no name) or on error. Read-only; valid only while the VM is parked.
const char* shimDebugFrameModule(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || module->name == NULL) return "";
    return module->name->value;
}
```

In `crates/wren-core/csrc/shim.h`, add the prototype next to the other `shimDebugFrame*` declarations:

```c
const char* shimDebugFrameModule(ObjFiber* fiber, int index);
```

- [ ] **Step 4: Add the FFI decl**

In `crates/wren-core/src/vm/ffi.rs`, add to the `extern "C"` block near `shimDebugFrameName`:

```rust
    pub fn shimDebugFrameModule(fiber: *mut ObjFiber, index: c_int) -> *const c_char;
```

- [ ] **Step 5: Add `FrameInfo.module` + populate it**

In `crates/wren-core/src/vm/debug.rs`, add the field to `FrameInfo`:

```rust
pub struct FrameInfo {
    /// The function's debug name (may be empty).
    pub name: String,
    /// Source line of the frame's current instruction.
    pub line: i32,
    /// Name of the module this frame's function belongs to ("" for core).
    pub module: String,
}
```

Update `collect_frames` to read the module per frame:

```rust
fn collect_frames(fiber: *mut ObjFiber) -> Vec<FrameInfo> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    (0..count)
        .rev()
        .map(|i| {
            let line = unsafe { ffi::shimDebugFrameLine(fiber, i) };
            let name_ptr = unsafe { ffi::shimDebugFrameName(fiber, i) };
            let name = if name_ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, i) });
            FrameInfo { name, line, module }
        })
        .collect()
}
```

- [ ] **Step 6: Run the test + regression**

Run: `cargo test -p wren-core --features debug --lib frame_info_carries_module_name` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (additive; existing FrameInfo consumers still compile)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS (stackTrace ignores the new field for now)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/csrc crates/wren-core/src/vm
git commit -m "feat(debug): expose per-frame module name (shimDebugFrameModule + FrameInfo.module)"
```

---

## Task 2: breakpoint model keyed by `(module, line)` + hook match

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`
- Modify: `crates/wren-dap/src/server.rs` (migrate the `setBreakpoints` caller to the new API)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `shimDebugFrameModule` (Task 1), `FrameInfo.module`.
- Produces: `Breakpoints` keyed by `(String, i32)`; `spec(module: &str, line: i32)`; `set_for_module(module: String, lines: HashMap<i32, BreakpointSpec>)`; `set(HashMap<(String, i32), BreakpointSpec>)`; `from_lines` keys under `"main"`. The hook matches the current frame's module.

- [ ] **Step 1: Write the failing tests**

```rust
    #[test]
    fn breakpoint_in_imported_module_stops_there() {
        use crate::vm::CWrenVm;
        use std::collections::HashMap;
        // main imports lib; lib's module body runs during import. A breakpoint
        // keyed to module "lib" line 2 must fire inside lib.
        let lib_src = "System.print(\"in lib\")\nvar z = 1 + 1\n";
        let main_src = "import \"lib\"\nSystem.print(\"in main\")\n";
        let bps = Breakpoints::new(std::collections::HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("lib".to_string(), 2), BreakpointSpec::plain());
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::with_modules(
                |_| {},
                |_importer: &str, name: &str| Some(name.to_string()),
                move |name: &str| {
                    if name == "lib" { Some("System.print(\"in lib\")\nvar z = 1 + 1\n".to_string()) }
                    else { None }
                },
            );
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", main_src);
            vm.detach_debugger();
            let _ = lib_src; // keep the reference local for clarity
        });
        assert_eq!(session.wait_stopped(), Some(2));
        let frames = session.stack_trace();
        assert_eq!(frames[0].module, "lib", "should be stopped inside lib");
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn set_for_module_replaces_only_that_module() {
        use std::collections::HashMap;
        let bps = Breakpoints::new(std::collections::HashSet::new());
        let mut a: HashMap<i32, BreakpointSpec> = HashMap::new();
        a.insert(10, BreakpointSpec::plain());
        bps.set_for_module("a".to_string(), a);
        let mut b: HashMap<i32, BreakpointSpec> = HashMap::new();
        b.insert(20, BreakpointSpec::plain());
        bps.set_for_module("b".to_string(), b);
        // Replacing "a" must not touch "b".
        let mut a2: HashMap<i32, BreakpointSpec> = HashMap::new();
        a2.insert(11, BreakpointSpec::plain());
        bps.set_for_module("a".to_string(), a2);
        assert!(bps.spec("a", 11).is_some());
        assert!(bps.spec("a", 10).is_none(), "old 'a' line removed");
        assert!(bps.spec("b", 20).is_some(), "'b' untouched");
    }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-core --features debug --lib breakpoint_in_imported_module_stops_there`
Run: `cargo test -p wren-core --features debug --lib set_for_module_replaces_only_that_module`
Expected: FAIL — `set`/`spec` take the old shapes; `set_for_module` missing.

- [ ] **Step 3: Rework `Breakpoints`**

Replace the `Breakpoints` struct + impl in `crates/wren-core/src/vm/debug.rs`:

```rust
pub struct Breakpoints(Arc<Mutex<HashMap<(String, i32), BreakpointSpec>>>);

impl Breakpoints {
    /// Create a handle seeded with the given lines (each gets a plain spec under "main").
    pub fn new(lines: HashSet<i32>) -> Self {
        Breakpoints(Arc::new(Mutex::new(Self::from_lines(lines))))
    }

    /// Build a plain spec map from bare lines, keyed under the default module "main".
    pub fn from_lines(lines: HashSet<i32>) -> HashMap<(String, i32), BreakpointSpec> {
        lines.into_iter().map(|l| (("main".to_string(), l), BreakpointSpec::plain())).collect()
    }

    /// Replace the entire breakpoint map.
    pub fn set(&self, specs: HashMap<(String, i32), BreakpointSpec>) {
        *self.0.lock().unwrap() = specs;
    }

    /// Replace breakpoints for `module` only, leaving other modules intact.
    pub fn set_for_module(&self, module: String, lines: HashMap<i32, BreakpointSpec>) {
        let mut map = self.0.lock().unwrap();
        map.retain(|(m, _), _| m != &module);
        for (line, spec) in lines {
            map.insert((module.clone(), line), spec);
        }
    }

    /// The spec at `(module, line)`, cloned out of the lock. Called by the hook.
    pub(crate) fn spec(&self, module: &str, line: i32) -> Option<BreakpointSpec> {
        self.0.lock().unwrap().get(&(module.to_string(), line)).cloned()
    }
}
```

- [ ] **Step 4: Match by module in the hook**

In `debug_hook_trampoline`, replace the spec lookup (currently `let spec = hook.breakpoints.spec(line);`) with a module-aware lookup. `depth` (the `usize` frame count) is already in scope and `>= 1` here (the `depth == 0` guard returned earlier):

```rust
        let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, depth as i32 - 1) });
        let spec = hook.breakpoints.spec(&module, line);
```

- [ ] **Step 5: Migrate the DAP `setBreakpoints` caller**

In `crates/wren-dap/src/server.rs`, the `setBreakpoints` arm builds `HashMap<i32, BreakpointSpec>` and calls `breakpoints.set(specs)`. Change it to derive the module from the source path and call `set_for_module` (registry recording is added in Task 4):

```rust
            "setBreakpoints" => {
                let args = &message["arguments"];
                let path = args["source"]["path"].as_str().unwrap_or("");
                let module = std::path::Path::new(path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let specs: std::collections::HashMap<i32, BreakpointSpec> = args["breakpoints"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|b| {
                        let line = b["line"].as_i64()? as i32;
                        let spec = if let Some(log) = b["logMessage"].as_str() {
                            BreakpointSpec::with_log(log)
                        } else if let Some(cond) = b["condition"].as_str().filter(|c| !c.is_empty()) {
                            BreakpointSpec::with_condition(cond)
                        } else {
                            BreakpointSpec::plain()
                        };
                        Some((line, spec))
                    }).collect())
                    .unwrap_or_default();
                let verified: Vec<Value> = args["breakpoints"].as_array()
                    .map(|a| a.iter().filter_map(|b| {
                        let line = b["line"].as_i64()?;
                        Some(json!({"verified": true, "line": line}))
                    }).collect())
                    .unwrap_or_default();
                breakpoints.set_for_module(module, specs);
                write(&writer, &response_with_seq(&seq, &message, json!({"breakpoints": verified})));
            }
```

- [ ] **Step 6: Run the tests + regression**

Run: `cargo test -p wren-core --features debug --lib breakpoint_in_imported_module_stops_there` → PASS
Run: `cargo test -p wren-core --features debug --lib set_for_module_replaces_only_that_module` → PASS
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS (single-module tests still stop via the "main" default; conditions/logpoints/steps unaffected)
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS (existing tests send `source.path` = the program, whose stem equals the launch module, so stem-keying matches)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-dap/src/server.rs
git commit -m "feat(debug): key breakpoints by (module, line); match the current frame's module"
```

---

## Task 3: DAP module registry + filesystem loader (imports run under the debugger)

**Files:**
- Modify: `crates/wren-dap/src/session.rs`
- Modify: `crates/wren-dap/src/server.rs`
- Create: `crates/wren-dap/tests/fixtures/multi_main.wren`, `crates/wren-dap/tests/fixtures/multi_helper.wren`
- Test: `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Produces: `pub struct ModuleRegistry(Arc<Mutex<HashMap<String, String>>>)` with `new()`, `record(&self, name: &str, path: &str)`, `path_for(&self, name: &str) -> Option<String>`, `Clone`, `Default`; `spawn_driver`/`launch` take a `ModuleRegistry`; `launch` installs a filesystem loader via `CWrenVm::with_modules`.

- [ ] **Step 1: Write the failing e2e test + fixtures**

Create `crates/wren-dap/tests/fixtures/multi_helper.wren`:

```wren
System.print("hello from helper")
```

Create `crates/wren-dap/tests/fixtures/multi_main.wren`:

```wren
import "multi_helper"
System.print("main done")
```

Add to `crates/wren-dap/tests/dap_e2e.rs` (raw-frame harness style, mirror `launch_runs_program_and_emits_output_then_terminated`):

```rust
#[test]
fn import_runs_under_debugger() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let prog = fixture("multi_main.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut helper_output = false;
    let mut terminated = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "output" && m["body"]["output"].as_str().unwrap_or("").contains("hello from helper") {
            helper_output = true;
        }
        if m["event"] == "terminated" { terminated = true; break; }
    }
    assert!(helper_output, "the imported module did not run (no helper output)");
    assert!(terminated);

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e import_runs_under_debugger`
Expected: FAIL — `launch` installs no module loader, so `import "multi_helper"` fails and no helper output appears.

- [ ] **Step 3: Add `ModuleRegistry`**

In `crates/wren-dap/src/session.rs`, add near the top (after imports):

```rust
/// Shared map from Wren module name to the absolute source path it loaded from.
/// Filled on launch (main module) and on each import load; read by
/// `setBreakpoints` (path→name) and `stackTrace` (name→path).
#[derive(Clone, Default)]
pub struct ModuleRegistry(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>);

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn record(&self, name: &str, path: &str) {
        self.0.lock().unwrap().insert(name.to_string(), path.to_string());
    }
    pub fn path_for(&self, name: &str) -> Option<String> {
        self.0.lock().unwrap().get(name).cloned()
    }
}
```

- [ ] **Step 4: Install the loader in `launch` + thread the registry**

Change `spawn_driver` and `launch` signatures to take a `ModuleRegistry`, and have `launch` install a filesystem loader. Replace `launch`'s body so it uses `CWrenVm::with_modules`:

```rust
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints, pause: Pause, exc_filters: ExceptionFilters, registry: ModuleRegistry) -> Sender<DriverCommand> {
    // …existing channel setup…
    // In the Launch arm: session = Some(launch(&writer, &seq, &breakpoints, &pause, &exc_filters, &registry, &program));
}

fn launch(writer: &Writer, seq: &Arc<Seq>, breakpoints: &Breakpoints, pause: &Pause, exc_filters: &ExceptionFilters, registry: &ModuleRegistry, program: &str) -> DebugSession {
    let source = std::fs::read_to_string(program).unwrap_or_default();
    let module = std::path::Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "main".to_string());
    // Record the main module's path so stackTrace can resolve it.
    let prog_abs = std::fs::canonicalize(program)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| program.to_string());
    registry.record(&module, &prog_abs);

    // Imports resolve relative to the program's directory.
    let base_dir = std::path::Path::new(program)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));

    let (session, hook) = DebugSession::new_with_handles(
        breakpoints.clone(),
        pause.clone(),
        exc_filters.clone(),
    );

    let out_writer = writer.clone();
    let out_seq = seq.clone();
    let reg = registry.clone();
    std::thread::spawn(move || {
        let write_fn = move |text: &str| {
            write(&out_writer, &event(&out_seq, "output", json!({
                "category": "stdout",
                "output": text,
            })));
        };
        let resolve_dir = base_dir.clone();
        let load_dir = base_dir.clone();
        let load_reg = reg.clone();
        let mut vm = CWrenVm::with_modules(
            write_fn,
            move |importer: &str, name: &str| {
                // Mirror the CLI: ./ and ../ resolve relative to the importer dir;
                // bare names pass through (loaded relative to the program dir).
                if name.starts_with("./") || name.starts_with("../") {
                    let importer_dir = std::path::Path::new(importer)
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| resolve_dir.clone());
                    Some(importer_dir.join(name).to_string_lossy().into_owned())
                } else {
                    Some(name.to_string())
                }
            },
            move |name: &str| {
                let path = load_dir.join(format!("{name}.wren"));
                match std::fs::read_to_string(&path) {
                    Ok(src) => {
                        let abs = std::fs::canonicalize(&path)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
                        load_reg.record(name, &abs);
                        Some(src)
                    }
                    Err(_) => None,
                }
            },
        );
        vm.attach_debugger(hook);
        let _ = vm.interpret(&module, &source);
        vm.detach_debugger();
    });

    session
}
```

- [ ] **Step 5: Create the registry in `run()` and pass it to `spawn_driver`**

In `crates/wren-dap/src/server.rs` `run()`, create the registry next to `pause`/`exc_filters` and pass a clone into `spawn_driver` (keep a clone in scope for Task 4's `setBreakpoints`/`stackTrace` use):

```rust
    let registry = wren_dap::session::ModuleRegistry::new();
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone(), pause.clone(), exc_filters.clone(), registry.clone());
```

(Use the crate-correct path to `ModuleRegistry` — e.g. `crate::session::ModuleRegistry` inside `server.rs`. Add a `use` if it reads cleaner.)

- [ ] **Step 6: Run the test + suites**

Run: `cargo test -p wren-dap --test dap_e2e import_runs_under_debugger` → PASS
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo test --workspace` (feature off) → 0 failures
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS — imports now run; existing single-file flows unaffected.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(dap): filesystem module loader + module registry (imports run under the debugger)"
```

---

## Task 4: stackTrace source attribution + setBreakpoints registry recording + docs

**Files:**
- Modify: `crates/wren-dap/src/session.rs` (stackTrace `source`)
- Modify: `crates/wren-dap/src/server.rs` (`setBreakpoints` records into the registry; pass the registry to `setBreakpoints`/`stackTrace`)
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`

**Interfaces:**
- Consumes: `ModuleRegistry` (Task 3), `FrameInfo.module` (Task 1), per-module breakpoints (Task 2).
- Produces: per-frame `source { name, path }` in `stackTrace`; `setBreakpoints` records `stem → canonical(path)`.

- [ ] **Step 1: Write the failing e2e test**

Add to `crates/wren-dap/tests/dap_e2e.rs` (set a breakpoint in the helper, launch the main that imports it, assert the stop's stackTrace top frame points at the helper file):

```rust
#[test]
fn breakpoint_in_imported_file_reports_helper_source() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so));
    let mut client = to_server.clone();
    let main_prog = fixture("multi_main.wren");
    let helper = fixture("multi_helper.wren");

    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    // Breakpoint on line 1 of the helper file (its module body).
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":helper},"breakpoints":[{"line":1}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":main_prog}}))).unwrap();

    let mut reader = BufReader::new(from_server.clone());
    let mut stopped = false;
    let mut source_ok = false;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            stopped = true;
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"stackTrace","arguments":{"threadId":1}}))).unwrap();
        }
        if m["command"] == "stackTrace" && m["type"] == "response" {
            let path = m["body"]["stackFrames"][0]["source"]["path"].as_str().unwrap_or("");
            source_ok = path.ends_with("multi_helper.wren");
            client.write_all(&frame(serde_json::json!({"seq":11,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" { break; }
    }
    assert!(stopped, "expected a stop inside the imported helper");
    assert!(source_ok, "stackTrace top frame should point at multi_helper.wren");

    to_server.close();
    server.join().unwrap();
}
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e breakpoint_in_imported_file_reports_helper_source`
Expected: FAIL — `setBreakpoints` doesn't record the helper path, and `stackTrace` frames carry no `source`, so `source.path` is null.

- [ ] **Step 3: Record the breakpoint source path into the registry**

In `crates/wren-dap/src/server.rs`, pass the `registry` into the `setBreakpoints` handling (it is already in scope in `run()` from Task 3). In the `setBreakpoints` arm, after computing `module` and before building specs, record the path so `stackTrace` can resolve it even before the module loads:

```rust
                if !path.is_empty() {
                    let abs = std::fs::canonicalize(path)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| path.to_string());
                    registry.record(&module, &abs);
                }
```

- [ ] **Step 4: Emit `source` in the stackTrace response**

In `crates/wren-dap/src/session.rs`, the driver `DriverCommand::StackTrace` arm builds DAP frames. Thread the `registry` into the driver (capture it in the `spawn_driver` closure, already available from Task 3) and add a `source` to each frame:

```rust
                DriverCommand::StackTrace { request } => {
                    let frames = session.as_ref().map(|s| s.stack_trace()).unwrap_or_default();
                    let stack_frames: Vec<Value> = frames.iter().enumerate().map(|(i, f)| {
                        let source = match registry.path_for(&f.module) {
                            Some(path) => json!({ "name": format!("{}.wren", f.module), "path": path }),
                            None => json!({ "name": f.module }),
                        };
                        json!({
                            "id": i as i64,
                            "name": f.name,
                            "line": f.line,
                            "column": 0,
                            "source": source,
                        })
                    }).collect();
                    let total = stack_frames.len();
                    write(&writer, &response_with_seq(&seq, &request, json!({
                        "stackFrames": stack_frames,
                        "totalFrames": total,
                    })));
                }
```

(The driver thread closure must capture `registry` — add it to the values moved into `spawn_driver`'s thread, alongside `writer`/`seq`/`breakpoints`/`pause`/`exc_filters`.)

- [ ] **Step 5: Run the test + suites**

Run: `cargo test -p wren-dap --test dap_e2e breakpoint_in_imported_file_reports_helper_source` → PASS
Run: `cargo test -p wren-dap --test dap_e2e` → all PASS
Run: `cargo test --workspace` (feature off) → 0 failures
Run: `cargo test -p wren-core --features debug --lib debug::` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 6: Docs**

Update `crates/wren-dap/README.md` and `editors/vscode/README.md`: the debugger now supports **multi-file programs** — `import`ed modules run under the debugger, breakpoints can be set in imported files, and stack frames show the correct source file. Note the limitation: modules are identified by file **stem**, so two files with the same basename in different directories are not distinguished (flat layouts are unaffected).

- [ ] **Step 7: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md
git commit -m "feat(dap): per-frame source attribution + multi-file breakpoint binding"
```

---

## Self-Review

**Spec coverage:**
- *Filesystem module loader in the DAP launch* → Task 3 (`with_modules`, importer-relative resolve, program-dir load).
- *Breakpoints keyed by `(module, line)` + hook match* → Task 2 (`Breakpoints` rework, `spec(module,line)`, `shimDebugFrameModule` lookup).
- *Module registry (name↔path)* → Task 3 (`ModuleRegistry`), recorded on launch + load (Task 3) and on `setBreakpoints` (Task 4).
- *Per-frame `source` in stackTrace* → Task 4.
- *setBreakpoints honoring `source.path`, per-module replacement* → Task 2 (`set_for_module` + stem keying) + Task 4 (registry recording).
- *No C VM patch / feature-off byte-identical* → only `shimDebugFrameModule` added (always-compiled shim), no `build.rs` change; every task runs the feature-off build.
- *`from_lines` keys under "main"* → Task 2.
- *Documented stem limitation* → Task 4 docs.
- *Testing (core unit, e2e, regression)* → Tasks 1–4.

**Placeholder scan:** No TBD/TODO. Task 3 Step 4 shows `spawn_driver` with elided existing arms (`// …existing…`) but the signature change + the `launch` body are given in full; the implementer keeps the other arms as-is. Task 1 is additive (its test is a real assertion on the new field, with the full suite as the regression gate).

**Type consistency:** `Breakpoints` (`set(HashMap<(String,i32),BreakpointSpec>)`, `set_for_module(String, HashMap<i32,BreakpointSpec>)`, `spec(&str, i32)`, `from_lines(HashSet<i32>) -> HashMap<(String,i32),BreakpointSpec>`); `FrameInfo { name, line, module }`; `shimDebugFrameModule(*mut ObjFiber, c_int) -> *const c_char`; `ModuleRegistry` (`new`, `record(&str,&str)`, `path_for(&str)->Option<String>`); `spawn_driver(.., ModuleRegistry)` / `launch(.., &ModuleRegistry, &str)` are consistent across tasks. The hook uses `depth as i32 - 1` (top frame) for `shimDebugFrameModule`, matching the `count-1`=top convention used by `collect_frames`/`module_of`.

**Ordering:** Task 1 exposes the frame module (additive, nothing matches on it yet); Task 2 reworks the breakpoint model + hook to match by module and migrates the one DAP caller (build stays green; existing e2e pass because `source.path` stem = launch module); Task 3 makes imports run + adds the registry; Task 4 surfaces source attribution + binds breakpoints across files. Each task ends green and independently reviewable.
