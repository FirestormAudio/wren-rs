//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. On a breakpoint line the trampoline parks the VM thread
//! inside the hook and services commands from a [`DebugSession`] controller
//! over channels until told to resume.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::os::raw::c_uchar;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::ffi::{self, ObjFiber, WrenVM};
use crate::compiler::types::DebugLocal;

/// A shared, mutable set of breakpoint lines. Cloneable: the hook holds one
/// clone (read each line) and a controller (e.g. the DAP reader thread) holds
/// another to update breakpoints at any time.
#[derive(Clone)]
pub struct Breakpoints(Arc<Mutex<HashSet<i32>>>);

impl Breakpoints {
    /// Create a handle seeded with the given lines.
    pub fn new(lines: HashSet<i32>) -> Self {
        Breakpoints(Arc::new(Mutex::new(lines)))
    }

    /// Replace the breakpoint set.
    pub fn set(&self, lines: HashSet<i32>) {
        *self.0.lock().unwrap() = lines;
    }

    /// Whether `line` is a breakpoint. Called by the hook on each line.
    pub(crate) fn contains(&self, line: i32) -> bool {
        self.0.lock().unwrap().contains(&line)
    }
}

thread_local! {
    static HOOK: RefCell<Option<DebugHook>> = const { RefCell::new(None) };
    static DEBUG_INFO: RefCell<HashMap<usize, Vec<DebugLocal>>> =
        RefCell::new(HashMap::new());
}

/// Register a function's (byte-offset) local debug info, keyed by its C `ObjFn*`.
pub(crate) fn register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>) {
    DEBUG_INFO.with(|d| {
        d.borrow_mut().insert(fn_ptr, locals);
    });
}

/// One call-stack frame captured at a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    /// The function's debug name (may be empty).
    pub name: String,
    /// Source line of the frame's current instruction.
    pub line: i32,
}

/// One local variable captured at a stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalVar {
    /// The variable's source name.
    pub name: String,
    /// The variable's rendered value (e.g. `"10"`, `"true"`, `"null"`, `"[Foo]"`).
    pub value: String,
}

#[derive(Clone, Copy)]
enum StepKind {
    Over,
    Into,
    Out,
}

#[derive(Clone, Copy)]
struct StepMode {
    kind: StepKind,
    start_depth: usize,
}

enum DebugCommand {
    StackTrace,
    Locals { frame_index: i32 },
    Continue,
    StepOver,
    StepIn,
    StepOut,
}

enum DebugEvent {
    Stopped { line: i32 },
    StackTrace(Vec<FrameInfo>),
    Locals(Vec<LocalVar>),
    Terminated,
}

/// VM-thread side of a debug session. Install with [`install`] (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting.
pub struct DebugHook {
    breakpoints: Breakpoints,
    /// Per-frame last-seen line (indexed by call depth − 1).  Keeping this
    /// per-frame prevents the post-return continuation at the call site from
    /// re-firing after a callee has dirtied the single shared last_line.
    last_lines: Vec<i32>,
    /// Call depth observed on the previous hook invocation, used to detect
    /// frame entry so the new slot can be reset.
    last_depth: usize,
    step: Option<StepMode>,
    cmd_rx: Receiver<DebugCommand>,
    event_tx: Sender<DebugEvent>,
}

/// Controller side of a debug session. Lives on the driver thread.
pub struct DebugSession {
    cmd_tx: Sender<DebugCommand>,
    event_rx: Receiver<DebugEvent>,
}

impl DebugSession {
    /// Create a controller + hook pair that breaks on the given source lines.
    pub fn new(breakpoints: HashSet<i32>) -> (DebugSession, DebugHook) {
        Self::new_with_breakpoints(Breakpoints::new(breakpoints))
    }

    /// Create a controller + hook pair sharing an existing `Breakpoints` handle,
    /// so breakpoints can be updated at runtime through that handle.
    pub fn new_with_breakpoints(breakpoints: Breakpoints) -> (DebugSession, DebugHook) {
        let (cmd_tx, cmd_rx) = channel();
        let (event_tx, event_rx) = channel();
        (
            DebugSession { cmd_tx, event_rx },
            DebugHook {
                breakpoints,
                last_lines: Vec::new(),
                last_depth: 0,
                step: None,
                cmd_rx,
                event_tx,
            },
        )
    }

    /// Block until the VM stops at a breakpoint. Returns the line, or `None`
    /// if the program terminated without stopping again.
    pub fn wait_stopped(&self) -> Option<i32> {
        match self.event_rx.recv() {
            Ok(DebugEvent::Stopped { line }) => Some(line),
            _ => None,
        }
    }

    /// Request the current call stack (top frame first). Valid while stopped.
    pub fn stack_trace(&self) -> Vec<FrameInfo> {
        let _ = self.cmd_tx.send(DebugCommand::StackTrace);
        match self.event_rx.recv() {
            Ok(DebugEvent::StackTrace(frames)) => frames,
            _ => Vec::new(),
        }
    }

    /// Local variables in scope at `frame_index` (0 = innermost). Valid while stopped.
    pub fn locals(&self, frame_index: i32) -> Vec<LocalVar> {
        let _ = self.cmd_tx.send(DebugCommand::Locals { frame_index });
        match self.event_rx.recv() {
            Ok(DebugEvent::Locals(v)) => v,
            _ => Vec::new(),
        }
    }

    /// Resume execution until the next breakpoint or termination.
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(DebugCommand::Continue);
    }

    /// Resume, stopping at the next line in the current frame (not inside calls).
    pub fn step_over(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOver);
    }

    /// Resume, stopping at the next line executed, including inside a call.
    pub fn step_in(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepIn);
    }

    /// Resume, stopping at the next line after the current frame returns.
    pub fn step_out(&self) {
        let _ = self.cmd_tx.send(DebugCommand::StepOut);
    }
}

extern "C" fn debug_hook_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber, _ip: *mut c_uchar) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        let depth = unsafe { ffi::shimDebugFrameCount(fiber) } as usize;
        if depth == 0 {
            return;
        }

        // Extend per-frame last-line table as calls deepen.
        while hook.last_lines.len() < depth {
            hook.last_lines.push(-1);
        }
        // On a new call (depth increased), reset the callee slot so its first
        // line isn't accidentally deduped against a previous invocation.
        if depth > hook.last_depth {
            hook.last_lines[depth - 1] = -1;
        }
        hook.last_depth = depth;

        let frame_last = hook.last_lines[depth - 1];
        // Skip line 0 (synthetic trailer instructions like EndModule) and negative
        // lines (invalid/unknown), and deduplicate same-line revisits.
        if line <= 0 || line == frame_last {
            return;
        }
        hook.last_lines[depth - 1] = line;

        let bp_hit = hook.breakpoints.contains(line);
        let step_hit = match hook.step {
            Some(s) => match s.kind {
                StepKind::Over => depth <= s.start_depth,
                StepKind::Into => true,
                StepKind::Out => depth < s.start_depth,
            },
            None => false,
        };
        if !bp_hit && !step_hit {
            return;
        }
        hook.step = None; // any stop clears an in-progress step

        // Pause: notify the controller and service commands until resumed.
        let _ = hook.event_tx.send(DebugEvent::Stopped { line });
        loop {
            match hook.cmd_rx.recv() {
                Ok(DebugCommand::StackTrace) => {
                    let frames = collect_frames(fiber);
                    let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
                }
                Ok(DebugCommand::Locals { frame_index }) => {
                    let locals = collect_locals(vm, fiber, frame_index);
                    let _ = hook.event_tx.send(DebugEvent::Locals(locals));
                }
                Ok(DebugCommand::StepOver) => {
                    hook.step = Some(StepMode { kind: StepKind::Over, start_depth: depth });
                    break;
                }
                Ok(DebugCommand::StepIn) => {
                    hook.step = Some(StepMode { kind: StepKind::Into, start_depth: depth });
                    break;
                }
                Ok(DebugCommand::StepOut) => {
                    hook.step = Some(StepMode { kind: StepKind::Out, start_depth: depth });
                    break;
                }
                Ok(DebugCommand::Continue) => break,
                Err(_) => break,
            }
        }
    });
}

/// True iff a debug hook is installed on the current thread. Used to force
/// unoptimized compilation (so ip-range debug info stays valid) and to gate
/// `debug_locals` emission.
pub(crate) fn is_attached() -> bool {
    HOOK.with(|h| h.borrow().is_some())
}

/// Install `hook` on the current thread and register the global trampoline.
///
/// The trampoline is process-global and is never uninstalled at the C level;
/// behavior is gated entirely on thread-local state, so reinstalling the same
/// trampoline from many threads is safe.
pub fn install(hook: DebugHook) {
    HOOK.with(|h| *h.borrow_mut() = Some(hook));
    unsafe {
        // `wrenDebugHook` is a single C global written here from each attaching
        // thread. The writes race, but every write stores the identical pointer
        // value, and a racing reader sees either NULL or this trampoline (which
        // no-ops unless the reading thread has its own `HOOK` set) — so the race
        // is benign. Only ever active under `--features debug`.
        ffi::shimSetDebugHook(Some(debug_hook_trampoline));
    }
}

/// Clear the current thread's hook and signal termination to the controller.
pub fn uninstall() {
    HOOK.with(|h| {
        if let Some(hook) = h.borrow_mut().take() {
            let _ = hook.event_tx.send(DebugEvent::Terminated);
        }
    });
    // Drop debug-info entries. They are keyed by raw `ObjFn*` pointers that
    // become invalid once this VM is gone; a later VM on the same thread could
    // reuse an address. Clearing on detach prevents stale entries from
    // mislabeling a future session's locals.
    DEBUG_INFO.with(|d| d.borrow_mut().clear());
}

/// Collect in-scope locals for `frame_index` (0 = innermost). VM-thread only.
fn collect_locals(vm: *mut WrenVM, fiber: *mut ObjFiber, frame_index: i32) -> Vec<LocalVar> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index; // display index -> raw C frame index
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return Vec::new();
    }
    let ip = ip as u32;
    DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let Some(locals) = map.get(&fn_ptr) else {
            return Vec::new();
        };
        locals
            .iter()
            .filter(|l| ip >= l.start && ip < l.end)
            .map(|l| {
                let ptr = unsafe {
                    ffi::shimDebugRenderSlot(vm, fiber, raw, l.slot as std::os::raw::c_int)
                };
                let value = if ptr.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                LocalVar {
                    name: l.name.clone(),
                    value,
                }
            })
            .collect()
    })
}

/// Snapshot all frames of `fiber`, top frame first. Must run on the VM thread.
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
            FrameInfo { name, line }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::DebugSession;
    use crate::vm::CWrenVm;
    use std::collections::HashSet;

    #[test]
    fn pauses_and_resumes_at_breakpoint() {
        let (session, hook) = DebugSession::new(HashSet::from([2]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(2));
        session.resume();
        assert!(handle.join().unwrap(), "interpret should succeed after resume");
    }

    #[test]
    fn optimizer_is_skipped_while_a_debugger_is_attached() {
        use crate::compiler::optimize::optimize;
        use crate::compiler::Instruction;
        use std::collections::HashSet;
        use wren_syntax::Span;

        let intern = |_: &str| 0u32;
        // Instructions after `Return` are unreachable; DCE removes them.
        let make = || {
            (
                vec![
                    Instruction::Null,
                    Instruction::Return,
                    Instruction::Null,
                    Instruction::Pop,
                ],
                Vec::new(),
                vec![Span::point(0); 4],
            )
        };

        // No debugger attached: the optimizer runs and shrinks the stream.
        assert!(!super::is_attached());
        let (mut b, mut c, mut s) = make();
        optimize(&mut b, &mut c, &mut s, &intern);
        assert!(b.len() < 4, "optimizer should run when no debugger is attached");

        // Debugger attached: the optimizer is a no-op.
        let (_session, hook) = DebugSession::new(HashSet::new());
        super::install(hook);
        assert!(super::is_attached());
        let (mut b2, mut c2, mut s2) = make();
        optimize(&mut b2, &mut c2, &mut s2, &intern);
        assert_eq!(b2.len(), 4, "optimizer must be skipped while attached");
        super::uninstall();
    }

    #[test]
    fn step_over_does_not_descend_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint at line 6 (Foo.bar() call). Step over should land on line 7,
        // NOT inside bar() (lines 2-3).
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
System.print(\"after\")
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_over();
        assert_eq!(session.wait_stopped(), Some(7), "step over should reach line 7");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn step_in_descends_into_calls() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        let (session, hook) = DebugSession::new(HashSet::from([6]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(6));
        session.step_in();
        assert_eq!(session.wait_stopped(), Some(3), "step in should reach bar() body");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn step_out_returns_to_caller() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Breakpoint inside Foo.bar() body (line 3). step_out must execute
        // until the call depth drops below start_depth and then stop at the
        // next line in the caller frame — line 7 (System.print("after")).
        //
        // Line map (1-indexed, unoptimised):
        //   1  class Foo {
        //   2    static bar() {
        //   3      var x = 1
        //   4    }
        //   5  }
        //   6  Foo.bar()
        //   7  System.print("after")
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
System.print(\"after\")
";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3), "should break inside bar()");
        session.step_out();
        assert_eq!(
            session.wait_stopped(),
            Some(7),
            "step_out should return to caller at line 7"
        );
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn locals_are_scoped_to_the_current_block() {
        use crate::vm::CWrenVm;
        use std::collections::HashSet;
        // Two sibling blocks. Breakpoint at line 3 (inside the first block):
        // `a` is in scope, `b` (second block) is not.
        let src = "\
{
  var a = 10
  System.print(a)
}
{
  var b = 20
  System.print(b)
}
";
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", src);
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(3));
        let locals = session.locals(0);
        let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"a"), "expected `a` in scope, got {names:?}");
        assert!(!names.contains(&"b"), "`b` must not be in scope, got {names:?}");
        let a = locals.iter().find(|l| l.name == "a").unwrap();
        assert_eq!(a.value, "10");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn dynamic_breakpoint_added_after_session_creation_is_honored() {
        use super::Breakpoints;
        use crate::vm::CWrenVm;
        use std::collections::HashSet;

        // Start with NO breakpoints; add line 2 via the shared handle before running.
        let bps = Breakpoints::new(HashSet::new());
        let (session, hook) = DebugSession::new_with_breakpoints(bps.clone());
        bps.set(HashSet::from([2]));

        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
            vm.detach_debugger();
            r.is_ok()
        });
        assert_eq!(session.wait_stopped(), Some(2), "shared handle update must be seen by the hook");
        session.resume();
        assert!(handle.join().unwrap());
    }

    #[test]
    fn stack_trace_includes_caller_and_callee() {
        let src = "\
class Foo {
  static bar() {
    var x = 1
  }
}
Foo.bar()
";
        // Line 3 (`var x = 1`) is inside Foo.bar().
        let (session, hook) = DebugSession::new(HashSet::from([3]));
        let handle = std::thread::spawn(move || {
            let mut vm = CWrenVm::new(|_| {});
            vm.attach_debugger(hook);
            let result = vm.interpret("main", src);
            vm.detach_debugger();
            result.is_ok()
        });

        assert_eq!(session.wait_stopped(), Some(3));
        let frames = session.stack_trace();
        assert!(frames.len() >= 2, "expected >=2 frames, got {frames:?}");
        assert_eq!(frames[0].line, 3, "top frame should be at the breakpoint line");
        session.resume();
        assert!(handle.join().unwrap());
    }
}
