# VM Debugger Phase 12 — hit counts + function breakpoints Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add DAP `hitCondition` to source breakpoints (break on the Nth / every-Nth / ≥N hit) and function breakpoints (`setFunctionBreakpoints` — break when a named function is entered).

**Architecture:** A shared `HitCond` parser + a persistent (whole-run) `hit_counts` map on the hook gate both features. `hitCondition` slots onto `BreakpointSpec`; function breakpoints are a new `FunctionBreakpoints` handle checked on the hook's existing call-entry detection (`depth > last_depth`). Both reuse Phase 6's pure `eval_node` for conditions. No C VM patch.

**Tech Stack:** Rust (`wren-core`, `wren-dap`), DAP over stdio/TCP.

## Global Constraints

- **No C VM patch** — only Rust/DAP changes; feature-off builds stay byte-identical (`cargo build -p wren-core` unchanged). All debug runtime code behind the `debug` feature.
- The hook runs in the parked-hook model on the VM thread; condition evaluation reuses `eval_node` (pure — no VM re-entry, no `Value` deref in Rust).
- Backward-compatible: `BreakpointSpec` constructors keep their signatures (new field defaults `None`); `new_with_handles` gains a handle like `Pause`/`Detach` did; all Phase 1–11 tests pass.
- `hit_counts` is **persistent** for the run — it is NOT reset in `reset_stop_state`.
- Bare `N` hitCondition means `Eq(N)` (the Nth hit); an unparseable hitCondition is ignored (`None`).
- Function names carry no class prefix; anonymous blocks all share `<block>` (documented limitations).
- No new dependencies.
- IMPORTANT: signature-changing tasks must run the FULL suite (`cargo test -p wren-core --features debug`, `cargo test -p wren-dap`), not just `--lib` — integration-test targets are not compiled by `--lib`.

---

## File Structure

- `crates/wren-core/src/vm/debug.rs` — `HitCond` + `parse_hit_condition`; `BreakpointSpec.hit_condition` + `with_hit_condition`; `DebugHook.hit_counts` + `HitKey`; the source-bp hit gate; `FunctionBreakpoints`/`FnBreakSpec`/`FnMatcher`/`FnBreakInput` + matching; the hook call-entry check; `new_with_handles` 5th handle.
- `crates/wren-core/src/vm/mod.rs` — re-export `FunctionBreakpoints`, `FnBreakInput` (gated).
- `crates/wren-dap/src/server.rs` — `setBreakpoints` reads `hitCondition`; new `setFunctionBreakpoints` arm; capabilities; `FunctionBreakpoints` creation/threading.
- `crates/wren-dap/src/session.rs` — `spawn_driver`/`launch` thread `FunctionBreakpoints`.
- `crates/wren-dap/tests/dap_e2e.rs` + fixtures — hitCondition + function-breakpoint e2e.
- `crates/wren-dap/README.md`, `editors/vscode/README.md` — docs.

---

## Task 1: `hitCondition` on source breakpoints (core + DAP)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-dap/src/server.rs`
- Test: `crates/wren-core/src/vm/debug.rs` tests, `crates/wren-dap/tests/dap_e2e.rs`

**Interfaces:**
- Produces: `enum HitCond { Eq(u32), Ge(u32), Gt(u32), Lt(u32), Mod(u32) }` + `fn parse_hit_condition(&str) -> Option<HitCond>` + `HitCond::hits(u32)->bool`; `BreakpointSpec.hit_condition: Option<HitCond>` + `BreakpointSpec::with_hit_condition(self, &str) -> Self`; `DebugHook.hit_counts: HashMap<HitKey, u32>` + `enum HitKey { Line(String, i32), Func(String) }`.

- [ ] **Step 1: Write the failing core tests**

```rust
    #[test]
    fn hit_condition_eq_stops_only_on_nth() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        // Loop body line 2; hitCondition "3" stops only on the 3rd iteration.
        let src = "for (i in 0..5) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain().with_hit_condition("3"));
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        // Stops once, on the 3rd hit; read `i` to confirm it is 2 (0-based third).
        assert_eq!(session.wait_stopped(), Some(2));
        let top = session.stack_trace(1)[0].id;
        let scopes = session.scopes(top);
        let locals = scopes.iter().find(|s| s.name == "Locals").unwrap().var_ref;
        let vars = session.variables(locals);
        assert!(vars.iter().any(|v| v.name == "i" && v.value == "2"), "3rd hit → i==2; got {vars:?}");
        // No second stop: resume drains to completion.
        session.resume();
        let mut extra = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => { extra += 1; session.resume(); }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        assert_eq!(extra, 0, "hitCondition Eq(3) must stop exactly once");
        handle.join().unwrap();
    }

    #[test]
    fn hit_condition_mod_stops_every_nth() {
        use super::BreakpointSpec;
        use crate::vm::CWrenVm;
        use std::collections::{HashMap, HashSet};
        let src = "for (i in 0..6) {\n  System.print(i)\n}\n";
        let bps = Breakpoints::new(HashSet::new());
        let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
        map.insert(("main".to_string(), 2), BreakpointSpec::plain().with_hit_condition("%2"));
        bps.set(map);
        let (session, hook) = DebugSession::new_with_breakpoints(bps);
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        let mut stops = 0;
        loop {
            match session.wait_event() {
                DebugStop::Stopped { .. } => { stops += 1; session.resume(); }
                DebugStop::Output { .. } => {}
                DebugStop::Terminated => break,
            }
        }
        // 6 iterations, every 2nd hit → stops on hits 2,4,6 = 3 stops.
        assert_eq!(stops, 3, "hitCondition %2 over 6 hits → 3 stops");
        handle.join().unwrap();
    }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-core --features debug --lib hit_condition_`
Expected: FAIL — `with_hit_condition` missing.

- [ ] **Step 3: Add `HitCond` + parser**

In `crates/wren-core/src/vm/debug.rs` (near `BreakpointSpec`):

```rust
/// A parsed DAP hitCondition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitCond { Eq(u32), Ge(u32), Gt(u32), Lt(u32), Mod(u32) }

impl HitCond {
    /// Whether the (already-incremented) hit count satisfies this condition.
    fn hits(self, n: u32) -> bool {
        match self {
            HitCond::Eq(k) => n == k,
            HitCond::Ge(k) => n >= k,
            HitCond::Gt(k) => n > k,
            HitCond::Lt(k) => n < k,
            HitCond::Mod(k) => k != 0 && n % k == 0,
        }
    }
}

/// Parse a DAP hitCondition string. `None` = absent/empty/unparseable/zero.
/// Bare `N` → `Eq(N)`; `>=N`/`>N`/`<N`/`==N`/`%N` map to the obvious variant.
fn parse_hit_condition(s: &str) -> Option<HitCond> {
    let s = s.trim();
    let (ctor, rest): (fn(u32) -> HitCond, &str) = if let Some(r) = s.strip_prefix(">=") {
        (HitCond::Ge, r)
    } else if let Some(r) = s.strip_prefix("==") {
        (HitCond::Eq, r)
    } else if let Some(r) = s.strip_prefix('>') {
        (HitCond::Gt, r)
    } else if let Some(r) = s.strip_prefix('<') {
        (HitCond::Lt, r)
    } else if let Some(r) = s.strip_prefix('%') {
        (HitCond::Mod, r)
    } else {
        (HitCond::Eq, s)
    };
    let n: u32 = rest.trim().parse().ok()?;
    if n == 0 { return None; }
    Some(ctor(n))
}
```

- [ ] **Step 4: Add the `hit_condition` field + `with_hit_condition`**

Add the field to `BreakpointSpec`:

```rust
pub struct BreakpointSpec {
    condition: Option<Result<wren_syntax::ast::Expr, String>>,
    log_segments: Option<Vec<LogSeg>>,
    hit_condition: Option<HitCond>,
}
```

Update the three constructors to add `hit_condition: None` to each struct literal (`plain`, `with_condition`, `with_log`), and add the builder:

```rust
    /// Attach a parsed hitCondition (chainable). An unparseable string is ignored.
    pub fn with_hit_condition(mut self, s: &str) -> Self {
        self.hit_condition = parse_hit_condition(s);
        self
    }
```

- [ ] **Step 5: Add `hit_counts` + `HitKey` to the hook**

Add near the hook types:

```rust
/// Key for the persistent per-run hit counter.
#[derive(Clone, PartialEq, Eq, Hash)]
enum HitKey { Line(String, i32), Func(String) }
```

Add the field to `DebugHook` (after `error_value`):

```rust
    /// Per-run hit counter (breakpoint line / function name). NOT reset per stop.
    hit_counts: HashMap<HitKey, u32>,
```

Initialize it in `new_with_handles` (after `error_value: None,`):

```rust
                hit_counts: HashMap::new(),
```

(Do NOT add it to `reset_stop_state` — it persists for the whole run.)

- [ ] **Step 6: Gate the source-bp stop on the hit count**

Replace the `bp_hit` match in `debug_hook_trampoline` (the block starting `let bp_hit = match &spec {`) with a unified evaluate-condition → count → hitCondition → break/emit form:

```rust
        let bp_hit = match &spec {
            None => false,
            Some(spec) => {
                // 1. Condition (absent → true; error → don't break, warn once).
                let cond_ok = match &spec.condition {
                    None => true,
                    Some(Err(msg)) => { warn_condition_once(hook, line, msg); false }
                    Some(Ok(ast)) => match eval_node(vm, fiber, 0, ast).and_then(to_prim) {
                        Ok(p) => truthy(&p),
                        Err(msg) => { warn_condition_once(hook, line, &msg); false }
                    },
                };
                if !cond_ok {
                    false
                } else {
                    // 2. This hit counts; test the hitCondition (only touch the
                    //    counter when a hitCondition is present).
                    let hit_ok = match spec.hit_condition {
                        None => true,
                        Some(hc) => {
                            let c = hook.hit_counts.entry(HitKey::Line(module.clone(), line)).or_insert(0);
                            *c += 1;
                            hc.hits(*c)
                        }
                    };
                    if !hit_ok {
                        false
                    } else if let Some(segs) = &spec.log_segments {
                        // 3a. Logpoint: emit (gated by condition + hitCondition), never stop.
                        let text = format_logpoint(vm, fiber, segs);
                        let _ = hook.event_tx.send(DebugEvent::Output { text, category: "stdout" });
                        false
                    } else {
                        // 3b. Plain / conditional breakpoint: stop.
                        true
                    }
                }
            }
        };
```

(`module` is the `String` already computed just above via `shimDebugFrameModule`; it is cloned into the `HitKey`.)

- [ ] **Step 7: DAP — read `hitCondition` + advertise the capability**

In `crates/wren-dap/src/server.rs` `setBreakpoints`, where each spec is built, apply `with_hit_condition` when the field is present. Change the spec-building closure:

```rust
                        let mut spec = if let Some(log) = b["logMessage"].as_str() {
                            BreakpointSpec::with_log(log)
                        } else if let Some(cond) = b["condition"].as_str().filter(|c| !c.is_empty()) {
                            BreakpointSpec::with_condition(cond)
                        } else {
                            BreakpointSpec::plain()
                        };
                        if let Some(hc) = b["hitCondition"].as_str().filter(|c| !c.is_empty()) {
                            spec = spec.with_hit_condition(hc);
                        }
                        Some((line, spec))
```

In the `initialize` response body, add:

```rust
                    "supportsHitConditionalBreakpoints": true,
```

- [ ] **Step 8: DAP e2e for hitCondition**

Add to `crates/wren-dap/tests/dap_e2e.rs` (reuse an existing loop fixture or add `hit_loop.wren`: `for (i in 0..5) {\n  System.print(i)\n}\n`). Set a breakpoint with `"hitCondition":"3"` on line 2, launch, assert exactly one `stopped`, then continue to `terminated`:

```rust
#[test]
fn hit_condition_stops_once_over_dap() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch));
    let mut client = to_server.clone();
    let prog = fixture("hit_loop.wren");
    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setBreakpoints",
        "arguments":{"source":{"path":prog},"breakpoints":[{"line":2,"hitCondition":"3"}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();
    let mut reader = BufReader::new(from_server.clone());
    let mut stops = 0;
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" { stops += 1; client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap(); }
        if m["event"] == "terminated" { break; }
    }
    assert_eq!(stops, 1, "hitCondition 3 → exactly one stop");
    to_server.close();
    server.join().unwrap();
}
```

Create `crates/wren-dap/tests/fixtures/hit_loop.wren`:

```wren
for (i in 0..5) {
  System.print(i)
}
```

- [ ] **Step 9: Run the tests + regression**

Run: `cargo test -p wren-core --features debug --lib hit_condition_` → PASS
Run: `cargo test -p wren-core --features debug` → all PASS (full suite; existing bp/condition/logpoint tests unchanged by the restructure)
Run: `cargo test -p wren-dap` → all PASS (incl. the new e2e)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 10: Commit**

```bash
git add crates/wren-core/src/vm/debug.rs crates/wren-dap/src crates/wren-dap/tests
git commit -m "feat(debug): hitCondition on source breakpoints"
```

---

## Task 2: function breakpoints — core (handle + matcher + hook entry check)

**Files:**
- Modify: `crates/wren-core/src/vm/debug.rs`, `crates/wren-core/src/vm/mod.rs`
- Modify: `crates/wren-dap/src/session.rs` (one call-site: `launch` throwaway)
- Test: `crates/wren-core/src/vm/debug.rs` tests

**Interfaces:**
- Consumes: `HitCond`/`HitKey`/`hit_counts` (Task 1).
- Produces: `pub struct FunctionBreakpoints(Arc<Mutex<Vec<FnBreakSpec>>>)` (`new`/`set`/`snapshot`); `pub struct FnBreakInput { pub name, pub condition, pub hit_condition }`; `FunctionBreakpoints::set_inputs(Vec<FnBreakInput>)`; `new_with_handles(breakpoints, pause, exc_filters, detach, function_breakpoints)`; the hook stops with reason `"function breakpoint"` on entry to a matched function.

- [ ] **Step 1: Write the failing tests**

```rust
    #[test]
    fn function_breakpoint_stops_on_entry() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // `greet(_)` is a method on Speaker; the breakpoint on `greet` stops on entry.
        let src = "class Speaker {\n  greet(name) {\n    System.print(name)\n  }\n}\nvar s = Speaker.new()\ns.greet(\"hi\")\n";
        let bps = Breakpoints::new(HashSet::new());
        let fbps = FunctionBreakpoints::new();
        fbps.set_inputs(vec![FnBreakInput { name: "greet".to_string(), condition: None, hit_condition: None }]);
        let (session, hook) = DebugSession::new_with_handles(bps, Pause::new(), ExceptionFilters::new(), Detach::new(), fbps.clone());
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let _ = vm.interpret("main", src);
            vm.detach_debugger();
        });
        // Stops on entry to greet — inside the method body (line 3).
        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace(1);
        assert!(frames[0].name.starts_with("greet"), "top frame is greet; got {:?}", frames[0].name);
        session.resume();
        handle.join().unwrap();
    }

    #[test]
    fn method_name_of_strips_signature() {
        // The name part used for lenient matching: strip `init ` + the arg suffix.
        use super::method_name_of;
        assert_eq!(method_name_of("greet(_)"), "greet");
        assert_eq!(method_name_of("greet(_,_)"), "greet");
        assert_eq!(method_name_of("init new(_)"), "new");
        assert_eq!(method_name_of("x=(_)"), "x");
        assert_eq!(method_name_of("x"), "x");
    }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p wren-core --features debug --lib function_breakpoint`
Expected: FAIL — `FunctionBreakpoints`/`FnBreakInput`/`method_name_of` missing; `new_with_handles` takes 4 args.

- [ ] **Step 3: Add the function-breakpoint types + matching**

```rust
/// The set of active function breakpoints (shared like `Breakpoints`).
#[derive(Clone, Default)]
pub struct FunctionBreakpoints(Arc<Mutex<Vec<FnBreakSpec>>>);

/// One built function breakpoint.
struct FnBreakSpec {
    matcher: FnMatcher,
    condition: Option<Result<wren_syntax::ast::Expr, String>>,
    hit_condition: Option<HitCond>,
}

/// How a typed name matches a frame's function signature.
enum FnMatcher {
    /// The typed name looked like a full signature (contains `(`/`[`/`=`).
    Exact(String),
    /// A bare method name; match the signature's name part.
    Name(String),
}

/// Raw DAP input for one function breakpoint (parsed inside core).
pub struct FnBreakInput {
    pub name: String,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
}

impl FunctionBreakpoints {
    pub fn new() -> Self { Self::default() }

    /// Build specs from DAP inputs, parsing name → matcher, condition → AST,
    /// hitCondition → HitCond.
    pub fn set_inputs(&self, inputs: Vec<FnBreakInput>) {
        let specs = inputs.into_iter().map(|i| {
            let matcher = if i.name.contains('(') || i.name.contains('[') || i.name.contains('=') {
                FnMatcher::Exact(i.name)
            } else {
                FnMatcher::Name(i.name)
            };
            FnBreakSpec {
                matcher,
                condition: i.condition.filter(|c| !c.is_empty()).map(|c| wren_syntax::parser::parse_expression(&c)),
                hit_condition: i.hit_condition.as_deref().and_then(parse_hit_condition),
            }
        }).collect();
        *self.0.lock().unwrap() = specs;
    }

    /// Clone the current specs out of the lock (for the hook, per entry).
    pub(crate) fn snapshot(&self) -> Vec<FnBreakSpec> {
        self.0.lock().unwrap().iter().map(|s| FnBreakSpec {
            matcher: match &s.matcher {
                FnMatcher::Exact(x) => FnMatcher::Exact(x.clone()),
                FnMatcher::Name(x) => FnMatcher::Name(x.clone()),
            },
            condition: s.condition.clone(),
            hit_condition: s.hit_condition,
        }).collect()
    }
}

/// The method-name part of a function signature: strip a leading `"init "`, then
/// take the prefix up to the first of `(`, `[`, `=`.
fn method_name_of(sig: &str) -> &str {
    let s = sig.strip_prefix("init ").unwrap_or(sig);
    match s.find(|c| c == '(' || c == '[' || c == '=') {
        Some(i) => &s[..i],
        None => s,
    }
}

impl FnMatcher {
    fn matches(&self, sig: &str) -> bool {
        match self {
            FnMatcher::Exact(x) => x == sig,
            FnMatcher::Name(x) => method_name_of(sig) == x,
        }
    }
}
```

- [ ] **Step 4: Add the field + thread through the constructors**

Add the field to `DebugHook` (after `hit_counts`):

```rust
    /// Active function breakpoints (checked on frame entry).
    function_breakpoints: FunctionBreakpoints,
```

Update `new_with_breakpoints` + `new_with_handles`:

```rust
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
        Self::new_with_handles(breakpoints, Pause::new(), ExceptionFilters::new(), Detach::new(), FunctionBreakpoints::new())
    }

    pub fn new_with_handles(
        breakpoints: Breakpoints,
        pause: Pause,
        exc_filters: ExceptionFilters,
        detach: Detach,
        function_breakpoints: FunctionBreakpoints,
    ) -> (DebugSession, DebugHook) {
        // …existing channel setup + the DebugHook { … } literal, adding:
        //     function_breakpoints,
    }
```

Update EVERY other `new_with_handles` caller to pass `FunctionBreakpoints::new()` as the 5th arg — there are call sites in `debug.rs` tests (search `new_with_handles`) and one in `crates/wren-dap/src/session.rs` `launch` (pass a throwaway `wren_core::vm::FunctionBreakpoints::new()`; Task 3 threads the shared one). The full `cargo test -p wren-core --features debug` compiling is the check.

- [ ] **Step 5: Check function breakpoints on frame entry in the hook**

In `debug_hook_trampoline`, the current entry block is:

```rust
        if depth > hook.last_depth {
            hook.last_lines[depth - 1] = -1;
        }
        hook.last_depth = depth;
```

Change it to capture entry and evaluate function breakpoints (so a matched entry stops even if the first line would otherwise be deduped):

```rust
        let entered = depth > hook.last_depth;
        if entered {
            hook.last_lines[depth - 1] = -1;
        }
        hook.last_depth = depth;

        // Function breakpoint: on frame entry, match the new frame's function name.
        let fn_bp_hit = if entered {
            let sig = cstr(unsafe { ffi::shimDebugFrameName(fiber, depth as i32 - 1) });
            function_breakpoint_hit(vm, fiber, hook, &sig)
        } else {
            false
        };
```

Change the line-dedup early return so a firing function breakpoint is not skipped:

```rust
        let frame_last = hook.last_lines[depth - 1];
        if !fn_bp_hit && (line <= 0 || line == frame_last) {
            return;
        }
        hook.last_lines[depth - 1] = line;
```

Fold `fn_bp_hit` into the final stop decision + reason (which currently reads
`let reason = if bp_hit { "breakpoint" } else if pause_hit { "pause" } else { "step" };`
and the guard `if !bp_hit && !step_hit && !pause_hit { return; }`):

```rust
        let reason = if fn_bp_hit { "function breakpoint" }
            else if bp_hit { "breakpoint" }
            else if pause_hit { "pause" }
            else { "step" };
        if !bp_hit && !step_hit && !pause_hit && !fn_bp_hit {
            return;
        }
```

Add the helper (mirrors the source-bp condition+hit gate, keyed by function name):

```rust
/// Whether any function breakpoint fires for the just-entered frame named `sig`.
/// Evaluates the (optional) condition against the entered frame and applies the
/// (optional) hitCondition against a per-run counter.
fn function_breakpoint_hit(vm: *mut WrenVM, fiber: *mut ObjFiber, hook: &mut DebugHook, sig: &str) -> bool {
    for spec in hook.function_breakpoints.snapshot() {
        if !spec.matcher.matches(sig) {
            continue;
        }
        let cond_ok = match &spec.condition {
            None => true,
            Some(Err(_)) => false,
            Some(Ok(ast)) => matches!(eval_node(vm, fiber, 0, ast).and_then(to_prim).map(|p| truthy(&p)), Ok(true)),
        };
        if !cond_ok {
            continue;
        }
        let hit_ok = match spec.hit_condition {
            None => true,
            Some(hc) => {
                let c = hook.hit_counts.entry(HitKey::Func(sig.to_string())).or_insert(0);
                *c += 1;
                hc.hits(*c)
            }
        };
        if hit_ok {
            return true;
        }
    }
    false
}
```

Re-export `FunctionBreakpoints` and `FnBreakInput` in `crates/wren-core/src/vm/mod.rs` (add to the gated `pub use self::debug::{…}` list; verify the exact existing list).

- [ ] **Step 6: Run the tests + regression**

Run: `cargo test -p wren-core --features debug --lib function_breakpoint` → PASS
Run: `cargo test -p wren-core --features debug` → all PASS (FULL suite; all `new_with_handles` callers updated)
Run: `cargo test -p wren-dap` → all PASS (launch throwaway compiles)
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-core/src/vm crates/wren-dap/src/session.rs
git commit -m "feat(debug): function breakpoints (break on entry to a named function)"
```

---

## Task 3: function breakpoints — DAP wiring + e2e + docs

**Files:**
- Modify: `crates/wren-dap/src/server.rs`, `crates/wren-dap/src/session.rs`
- Modify: `crates/wren-dap/tests/dap_e2e.rs`
- Modify: `crates/wren-dap/README.md`, `editors/vscode/README.md`

**Interfaces:**
- Consumes: `FunctionBreakpoints` + `FnBreakInput` (Task 2).
- Produces: the `setFunctionBreakpoints` request + `supportsFunctionBreakpoints` capability; the shared handle threaded through `spawn_driver`/`launch`.

- [ ] **Step 1: Write the failing e2e**

Add to `crates/wren-dap/tests/dap_e2e.rs` (fixture `fn_bp.wren`):

```rust
#[test]
fn function_breakpoint_stops_over_dap() {
    let to_server = Pipe::new();
    let from_server = Pipe::new();
    let (si, so) = (to_server.clone(), from_server.clone());
    let server = std::thread::spawn(move || wren_dap::server::run(BufReader::new(si), so, wren_dap::server::ServerMode::Launch));
    let mut client = to_server.clone();
    let prog = fixture("fn_bp.wren");
    client.write_all(&frame(serde_json::json!({"seq":1,"type":"request","command":"initialize","arguments":{}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":2,"type":"request","command":"setFunctionBreakpoints",
        "arguments":{"breakpoints":[{"name":"greet"}]}}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":3,"type":"request","command":"configurationDone"}))).unwrap();
    client.write_all(&frame(serde_json::json!({"seq":4,"type":"request","command":"launch","arguments":{"program":prog}}))).unwrap();
    let mut reader = BufReader::new(from_server.clone());
    let mut reason = String::new();
    while let Some(m) = wren_dap::codec::read_message(&mut reader).unwrap() {
        if m["event"] == "stopped" {
            reason = m["body"]["reason"].as_str().unwrap_or("").to_string();
            client.write_all(&frame(serde_json::json!({"seq":10,"type":"request","command":"continue","arguments":{"threadId":1}}))).unwrap();
        }
        if m["event"] == "terminated" { break; }
    }
    assert_eq!(reason, "function breakpoint");
    to_server.close();
    server.join().unwrap();
}
```

Create `crates/wren-dap/tests/fixtures/fn_bp.wren`:

```wren
class Speaker {
  greet(name) {
    System.print(name)
  }
}
var s = Speaker.new()
s.greet("hi")
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p wren-dap --test dap_e2e function_breakpoint_stops_over_dap`
Expected: FAIL — `setFunctionBreakpoints` unhandled; no stop.

- [ ] **Step 3: Create + thread the shared `FunctionBreakpoints`**

In `crates/wren-dap/src/server.rs` `run()`, create the handle next to `pause`/`exc_filters`/`detach` and pass a clone into `spawn_driver`:

```rust
    let function_breakpoints = wren_core::vm::FunctionBreakpoints::new();
    let driver = spawn_driver(writer.clone(), seq.clone(), breakpoints.clone(), pause.clone(), exc_filters.clone(), registry.clone(), detach.clone(), function_breakpoints.clone());
```

In `crates/wren-dap/src/session.rs`, extend `spawn_driver` + `launch` to take the `FunctionBreakpoints` and pass it to `new_with_handles` (replacing the Task 2 throwaway):

```rust
pub fn spawn_driver(writer: Writer, seq: Arc<Seq>, breakpoints: Breakpoints, pause: Pause, exc_filters: ExceptionFilters, registry: ModuleRegistry, detach: Detach, function_breakpoints: FunctionBreakpoints) -> Sender<DriverCommand> {
    // …capture function_breakpoints; pass &function_breakpoints to launch in the Launch arm…
}
fn launch(writer: &Writer, seq: &Arc<Seq>, breakpoints: &Breakpoints, pause: &Pause, exc_filters: &ExceptionFilters, registry: &ModuleRegistry, detach: &Detach, function_breakpoints: &FunctionBreakpoints, program: &str) -> DebugSession {
    // …
    let (session, hook) = DebugSession::new_with_handles(breakpoints.clone(), pause.clone(), exc_filters.clone(), detach.clone(), function_breakpoints.clone());
    // …
}
```

Import `FunctionBreakpoints` in session.rs alongside `Pause`/`Detach`.

- [ ] **Step 4: Handle `setFunctionBreakpoints` + advertise the capability**

In `crates/wren-dap/src/server.rs`, add a request arm (reader thread, like `setBreakpoints`):

```rust
            "setFunctionBreakpoints" => {
                let arr = message["arguments"]["breakpoints"].as_array().cloned().unwrap_or_default();
                let inputs: Vec<wren_core::vm::FnBreakInput> = arr.iter().filter_map(|b| {
                    let name = b["name"].as_str()?.to_string();
                    Some(wren_core::vm::FnBreakInput {
                        name,
                        condition: b["condition"].as_str().map(|s| s.to_string()),
                        hit_condition: b["hitCondition"].as_str().map(|s| s.to_string()),
                    })
                }).collect();
                let verified: Vec<Value> = arr.iter().map(|_| json!({ "verified": true })).collect();
                function_breakpoints.set_inputs(inputs);
                write(&writer, &response_with_seq(&seq, &message, json!({ "breakpoints": verified })));
            }
```

In the `initialize` response body, add:

```rust
                    "supportsFunctionBreakpoints": true,
```

- [ ] **Step 5: Run the e2e + suites**

Run: `cargo test -p wren-dap --test dap_e2e function_breakpoint_stops_over_dap` → PASS
Run: `cargo test -p wren-dap` → all PASS
Run: `cargo test --workspace` (feature off) → 0 failures
Run: `cargo test -p wren-core --features debug` → all PASS
Run: `cargo build -p wren-core` (feature off) → clean
Expected: all PASS.

- [ ] **Step 6: Docs**

Update `crates/wren-dap/README.md` + `editors/vscode/README.md`: breakpoints now support **hit counts** (`hitCondition`: `N` = the Nth hit, `>=N`, `%N` every Nth, `>N`, `<N`) and **function breakpoints** (break when a named function/method is entered; a bare name like `greet` matches any arity, a full signature `greet(_)` matches that arity). Note the limitations: function names have no class prefix (so `Foo.bar` and `Bar.bar` both break on `bar`), and all anonymous closures share the name `<block>`.

- [ ] **Step 7: Commit**

```bash
git add crates/wren-dap README* editors/vscode/README.md crates/wren-dap/README.md crates/wren-dap/tests
git commit -m "feat(dap): function breakpoints (setFunctionBreakpoints) + docs"
```

---

## Self-Review

**Spec coverage:**
- *Component 0 — HitCond* → Task 1 (`HitCond`/`parse_hit_condition`/`hits`).
- *Component 1 — hitCondition on source breakpoints* → Task 1 (`BreakpointSpec.hit_condition`, `hit_counts`, the gated `bp_hit`, DAP `hitCondition`).
- *Component 2 — function breakpoints* → Task 2 (`FunctionBreakpoints`, matcher, `method_name_of`, the entry-hook check + reason).
- *Component 3 — DAP wiring* → Task 1 (hitCondition + `supportsHitConditionalBreakpoints`) + Task 3 (`setFunctionBreakpoints` + `supportsFunctionBreakpoints` + threading).
- *No C patch / feature-off byte-identical* → only Rust changes; every task runs the feature-off `wren-core` build.
- *Persistent counters (not reset per stop)* → Task 1 (added outside `reset_stop_state`).
- *Documented limitations* → Task 3 docs.
- *Testing (core unit, e2e, regression)* → Tasks 1–3.

**Placeholder scan:** No TBD/TODO. Task 2 Step 4 elides the `new_with_handles` body/literal with a comment (add `function_breakpoints,` to the existing literal) and instructs updating all callers — the surrounding types are given in full; Task 3 Step 3 elides the existing driver arms with a "…" preservation note. No missing code.

**Type consistency:** `HitCond`/`parse_hit_condition`/`HitCond::hits`; `BreakpointSpec.hit_condition` + `with_hit_condition(self,&str)`; `HitKey::{Line(String,i32), Func(String)}`; `DebugHook.{hit_counts, function_breakpoints}`; `FunctionBreakpoints::{new, set_inputs(Vec<FnBreakInput>), snapshot}`; `FnBreakInput { name, condition, hit_condition }`; `FnMatcher::{Exact, Name}` + `matches`; `method_name_of`; `function_breakpoint_hit(vm, fiber, hook, &str)`; `new_with_handles(breakpoints, pause, exc_filters, detach, function_breakpoints)`; `spawn_driver(.., FunctionBreakpoints)` / `launch(.., &FunctionBreakpoints, &str)`; reason literal `"function breakpoint"` are consistent across tasks.

**Ordering:** Task 1 lands hitCondition end-to-end (the shared `HitCond` + `hit_counts` it introduces are consumed by Task 2). Task 2 adds the function-breakpoint core (handle + matcher + entry hook), updating all `new_with_handles` callers so the build stays green (launch uses a throwaway). Task 3 wires the DAP request + threads the shared handle + docs. Each task ends green and independently reviewable.
