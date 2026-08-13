//! Stepping and locals debugger integration tests. Only built with
//! `--features debug`.
#![cfg(feature = "debug")]

use std::collections::HashSet;

use wren_core::vm::{CWrenVm, DebugSession};

#[test]
fn step_then_inspect_locals_via_public_api() {
    let src = "\
var total = 0
var i = 1
total = total + i
total = total + i
System.print(total)
";
    // Break at line 3, step over once, and confirm execution advances to line 4.
    let (session, hook) = DebugSession::new(HashSet::from([3]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(3));
    session.step_over();
    assert_eq!(session.wait_stopped(), Some(4));
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn locals_report_in_scope_values_via_public_api() {
    let src = "\
{
  var name = \"wren\"
  var count = 3
  System.print(count)
}
";
    let (session, hook) = DebugSession::new(HashSet::from([4]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });

    assert_eq!(session.wait_stopped(), Some(4));
    // stack_trace populates the per-stop frame table that scopes() resolves against.
    let top = session.stack_trace(1)[0].id;
    let scopes = session.scopes(top);
    let locals = session.variables(scopes[0].var_ref);
    let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"name"));
    assert!(names.contains(&"count"));
    assert_eq!(
        locals.iter().find(|l| l.name == "count").unwrap().value,
        "3"
    );
    assert_eq!(
        locals.iter().find(|l| l.name == "name").unwrap().value,
        "\"wren\""
    );
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn step_over_from_line1_of_module_vars() {
    // Regression: breakpoint at line 1 + step_over should stop at line 2, not re-fire
    // on the EndModule epilogue instructions (which formerly mapped to line 1 via
    // Span::point(0) → byte 0 → line 1).
    let src = "var x = 1\nvar y = 2\nvar z = 3\nSystem.print(z)\n";
    let (session, hook) = DebugSession::new(HashSet::from([1]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });

    assert_eq!(
        session.wait_stopped(),
        Some(1),
        "should stop at line 1 (breakpoint)"
    );
    session.step_over();
    assert_eq!(
        session.wait_stopped(),
        Some(2),
        "step over from line 1 should land on line 2"
    );
    session.resume();
    assert!(handle.join().unwrap());
}
