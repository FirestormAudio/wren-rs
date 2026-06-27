//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. On a breakpoint line the trampoline parks the VM thread
//! inside the hook and services commands from a [`DebugSession`] controller
//! over channels until told to resume.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::CStr;
use std::os::raw::c_uchar;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::ffi::{self, ObjFiber, WrenVM};

thread_local! {
    static HOOK: RefCell<Option<DebugHook>> = const { RefCell::new(None) };
}

/// One call-stack frame captured at a pause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    /// The function's debug name (may be empty).
    pub name: String,
    /// Source line of the frame's current instruction.
    pub line: i32,
}

enum DebugCommand {
    StackTrace,
    Continue,
}

enum DebugEvent {
    Stopped { line: i32 },
    StackTrace(Vec<FrameInfo>),
    Terminated,
}

/// VM-thread side of a debug session. Install with [`install`] (or
/// [`CWrenVm::attach_debugger`](crate::vm::CWrenVm::attach_debugger)) before
/// interpreting.
pub struct DebugHook {
    breakpoints: HashSet<i32>,
    last_line: i32,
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
        let (cmd_tx, cmd_rx) = channel();
        let (event_tx, event_rx) = channel();
        (
            DebugSession { cmd_tx, event_rx },
            DebugHook {
                breakpoints,
                last_line: -1,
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

    /// Resume execution until the next breakpoint or termination.
    pub fn resume(&self) {
        let _ = self.cmd_tx.send(DebugCommand::Continue);
    }
}

extern "C" fn debug_hook_trampoline(_vm: *mut WrenVM, fiber: *mut ObjFiber, _ip: *mut c_uchar) {
    HOOK.with(|h| {
        let mut guard = h.borrow_mut();
        let Some(hook) = guard.as_mut() else { return };
        let line = unsafe { ffi::shimDebugCurrentLine(fiber) };
        if line < 0 || line == hook.last_line {
            return;
        }
        hook.last_line = line;
        if !hook.breakpoints.contains(&line) {
            return;
        }

        // Pause: notify the controller and service commands until resumed.
        let _ = hook.event_tx.send(DebugEvent::Stopped { line });
        while let Ok(cmd) = hook.cmd_rx.recv() {
            match cmd {
                DebugCommand::StackTrace => {
                    let frames = collect_frames(fiber);
                    let _ = hook.event_tx.send(DebugEvent::StackTrace(frames));
                }
                DebugCommand::Continue => break,
            }
        }
    });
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
