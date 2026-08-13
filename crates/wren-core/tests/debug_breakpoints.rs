//! Breakpoint debugger integration tests. Only built with `--features debug`.
#![cfg(feature = "debug")]

use std::collections::HashSet;

use wren_core::vm::{CWrenVm, DebugSession};

#[test]
fn breakpoint_pause_stack_resume_via_public_api() {
    let (session, hook) = DebugSession::new(HashSet::from([2]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        result.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(2));
    let frames = session.stack_trace(1);
    assert!(!frames.is_empty());
    assert_eq!(frames[0].line, 2);
    session.resume();
    assert!(handle.join().unwrap());
}

/// Liveness test: a breakpoint on a line the script never reaches must not
/// cause `wait_stopped()` to hang — it must return `None` when the VM
/// terminates cleanly without hitting any breakpoint.
#[test]
fn no_breakpoint_hit_terminates_cleanly() {
    // Breakpoint on line 99; the script is only 3 lines long.
    let (session, hook) = DebugSession::new(HashSet::from([99]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let result = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        result.is_ok()
    });

    // The script finishes without hitting the breakpoint; detach_debugger sends
    // Terminated, so wait_stopped() must return None rather than blocking.
    assert_eq!(session.wait_stopped(), None);
    assert!(handle.join().unwrap());
}
