//! Phase 2 debugger integration tests. Only built with `--features debug`.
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
    let locals = session.locals(0);
    let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"name"));
    assert!(names.contains(&"count"));
    assert_eq!(locals.iter().find(|l| l.name == "count").unwrap().value, "3");
    assert_eq!(
        locals.iter().find(|l| l.name == "name").unwrap().value,
        "\"wren\""
    );
    session.resume();
    assert!(handle.join().unwrap());
}
