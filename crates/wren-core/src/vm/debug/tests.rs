//! Tests that need access to more than the public interface.

use super::{
    Breakpoints, DebugSession, DebugStop, Detach, ExceptionFilters, FnBreakInput,
    FunctionBreakpoints, Pause,
};
use crate::vm::CWrenVm;
use std::collections::HashSet;

#[test]
fn function_breakpoint_stops_on_entry() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // `greet(_)` is a method on Speaker; the breakpoint on `greet` stops on entry.
    let src = "class Speaker {\n  greet(name) {\n    System.print(name)\n  }\n  construct new() {}\n}\nvar s = Speaker.new()\ns.greet(\"hi\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let fbps = FunctionBreakpoints::new();
    fbps.set_inputs(vec![FnBreakInput {
        name: "greet".to_string(),
        condition: None,
        hit_condition: None,
    }]);
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        ExceptionFilters::new(),
        Detach::new(),
        fbps.clone(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", src);
        vm.detach_debugger();
    });
    // Stops on entry to greet — inside the method body (line 3).
    assert_eq!(session.wait_stopped(), Some(3));
    let frames = session.stack_trace(1);
    assert!(
        frames[0].name.starts_with("greet"),
        "top frame is greet; got {:?}",
        frames[0].name
    );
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

#[test]
fn detach_makes_the_hook_stop_firing() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "var a = 1\nvar b = 2\nvar c = 3\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("main".to_string(), 2), BreakpointSpec::plain());
    bps.set(map);
    let detach = Detach::new();
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        ExceptionFilters::new(),
        detach.clone(),
        FunctionBreakpoints::new(),
    );
    // Request detach up front: the breakpoint must NOT stop; the program runs through.
    detach.request();
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    let mut stops = 0;
    loop {
        match session.wait_event() {
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Output { .. } => {}
            DebugStop::Terminated => break,
        }
    }
    assert_eq!(stops, 0, "a detached hook must not stop");
    assert!(handle.join().unwrap());
}

#[test]
fn exception_filters_snapshot_roundtrip() {
    let f = ExceptionFilters::new();
    assert_eq!(f.snapshot(), (false, false));
    f.set(true, false);
    assert_eq!(f.snapshot(), (true, false));
    let g = f.clone(); // shares the same state
    g.set(false, true);
    assert_eq!(f.snapshot(), (false, true));
}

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
    assert!(
        handle.join().unwrap(),
        "interpret should succeed after resume"
    );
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
    assert_eq!(
        session.wait_stopped(),
        Some(7),
        "step over should reach line 7"
    );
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
    assert_eq!(
        session.wait_stopped(),
        Some(3),
        "step in should reach bar() body"
    );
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
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let scopes = session.scopes(top);
    let locals_ref = scopes[0].var_ref;
    let locals = session.variables(locals_ref);
    let names: Vec<&str> = locals.iter().map(|l| l.name.as_str()).collect();
    assert!(names.contains(&"a"), "expected `a` in scope, got {names:?}");
    assert!(
        !names.contains(&"b"),
        "`b` must not be in scope, got {names:?}"
    );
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
    bps.set(Breakpoints::from_lines(HashSet::from([2])));

    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(
        session.wait_stopped(),
        Some(2),
        "shared handle update must be seen by the hook"
    );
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
    let frames = session.stack_trace(1);
    assert!(frames.len() >= 2, "expected >=2 frames, got {frames:?}");
    assert_eq!(
        frames[0].line, 3,
        "top frame should be at the breakpoint line"
    );
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn expands_list_map_and_instance() {
    use std::collections::HashSet;
    // Line map (1-indexed):
    //  1  class Point {
    //  2    construct new(x, y) {
    //  3      _x = x
    //  4      _y = y
    //  5    }
    //  6  }
    //  7  {
    //  8    var list = [10, 20]
    //  9    var p = Point.new(1, 2)
    // 10    System.print(list)
    // 11  }
    let src = "\
class Point {
  construct new(x, y) {
_x = x
_y = y
  }
}
{
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(list)
}
";
    // Breakpoint at the System.print line (line 10), list+p in scope.
    let (session, hook) = DebugSession::new(HashSet::from([10]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(10));
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let locals = session.variables(session.scopes(top)[0].var_ref);

    let list = locals
        .iter()
        .find(|v| v.name == "list")
        .expect("list local");
    assert!(list.var_ref > 0, "list should be expandable");
    let elems = session.variables(list.var_ref);
    assert_eq!(
        elems.iter().map(|e| e.value.as_str()).collect::<Vec<_>>(),
        vec!["10", "20"]
    );

    let p = locals.iter().find(|v| v.name == "p").expect("p local");
    assert!(p.var_ref > 0, "instance should be expandable");
    let fields = session.variables(p.var_ref);
    assert!(
        fields.iter().any(|f| f.name == "_x" && f.value == "1"),
        "fields: {fields:?}"
    );
    assert!(
        fields.iter().any(|f| f.name == "_y" && f.value == "2"),
        "fields: {fields:?}"
    );

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn instance_fields_correctly_labeled_with_inherited_fields() {
    use std::collections::HashSet;
    // Animal has 1 field (_name, index 0).
    // Dog inherits Animal and adds _breed (index 1).
    // The C VM lays out Dog fields as: [0]=_name (inherited), [1]=_breed (own).
    // CLASS_FIELDS["Dog"] = ["_breed"] (own fields only, indexed from 0).
    // Before the fix: names.get(0)=>"_breed" paired with fields[0]=_name value,
    //                 names.get(1)=>None => "field 1" paired with fields[1]=_breed value.
    // After the fix:  inherited=2-1=1, so fields[0] => "field 0",
    //                 fields[1] => names[0] = "_breed".
    //
    // Line map (1-indexed):
    //  1  class Animal {
    //  2    construct new(name) {
    //  3      _name = name
    //  4    }
    //  5  }
    //  6  class Dog is Animal {
    //  7    construct new(name, breed) {
    //  8      super(name)
    //  9      _breed = breed
    // 10    }
    // 11  }
    // 12  {
    // 13    var d = Dog.new("Rex", "Lab")
    // 14    System.print(d)
    // 15  }
    let src = "\
class Animal {
  construct new(name) {
_name = name
  }
}
class Dog is Animal {
  construct new(name, breed) {
super(name)
_breed = breed
  }
}
{
  var d = Dog.new(\"Rex\", \"Lab\")
  System.print(d)
}
";
    // Breakpoint at System.print(d) line (line 14), d in scope.
    let (session, hook) = DebugSession::new(HashSet::from([14]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(14));
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let locals = session.variables(session.scopes(top)[0].var_ref);

    let d = locals.iter().find(|v| v.name == "d").expect("d local");
    assert!(d.var_ref > 0, "Dog instance should be expandable");
    let fields = session.variables(d.var_ref);

    // After the fix: own field _breed must be labelled "_breed" with value "Lab".
    assert!(
        fields
            .iter()
            .any(|f| f.name == "_breed" && f.value == "\"Lab\""),
        "own field _breed must be labelled correctly; fields: {fields:?}"
    );

    // After the fix: the inherited slot (index 0) must NOT be labelled "_breed"
    // (pre-fix it would be mislabelled as "_breed" with value "\"Rex\"").
    assert!(
        !fields
            .iter()
            .any(|f| f.name == "_breed" && f.value == "\"Rex\""),
        "inherited slot must not be mislabelled as _breed; fields: {fields:?}"
    );

    // The inherited slot should be shown with the generic "field 0" label.
    assert!(
        fields.iter().any(|f| f.name == "field 0"),
        "inherited slot should be labelled 'field 0'; fields: {fields:?}"
    );

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn evaluate_paths_locals_fields_and_index() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // Line map (1-indexed):
    //  1  class Point {
    //  2    construct new(x, y) {
    //  3      _x = x
    //  4      _y = y
    //  5    }
    //  6  }
    //  7  {
    //  8    var n = 41
    //  9    var list = [10, 20]
    // 10    var p = Point.new(1, 2)
    // 11    System.print(n)       ← breakpoint here
    // 12  }
    let src = "\
class Point {
  construct new(x, y) {
_x = x
_y = y
  }
}
{
  var n = 41
  var list = [10, 20]
  var p = Point.new(1, 2)
  System.print(n)
}
";
    // Breakpoint at System.print(n) line 11 (n, list, p in scope).
    let (session, hook) = DebugSession::new(HashSet::from([11]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(11));
    let frames = session.stack_trace(1);
    let top = frames[0].id;

    assert_eq!(session.evaluate(top, "n").unwrap().result, "41");
    assert_eq!(session.evaluate(top, "list[0]").unwrap().result, "10");
    assert_eq!(session.evaluate(top, "p.x").unwrap().result, "1"); // field _x
    assert!(session.evaluate(top, "list").unwrap().var_ref > 0); // expandable
    assert!(session.evaluate(top, "nope").is_err()); // unknown ident

    session.resume();
    assert!(handle.join().unwrap());
}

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
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let scopes = session.scopes(top);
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

#[test]
fn evaluate_null_comparison_via_handle() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // A local holding `null` resolves to a NULL_VAL handle. Before Fix 1,
    // `to_prim` would error because IsNum/IsBool/IsString all return 0 for
    // null handles. After adding `shimDebugValueIsNull` as the first check,
    // the handle correctly extracts as `Prim::Null` and the equality
    // comparisons work.
    //
    // Line map (1-indexed):
    //  1  {
    //  2    var z = null
    //  3    System.print(z)   ← breakpoint
    //  4  }
    let src = "{\n  var z = null\n  System.print(z)\n}\n";
    let (session, hook) = DebugSession::new(HashSet::from([3]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(3));
    let frames = session.stack_trace(1);
    let top = frames[0].id;

    assert_eq!(
        session.evaluate(top, "z == null").unwrap().result,
        "true",
        "null handle == null literal must evaluate to true"
    );
    assert_eq!(
        session.evaluate(top, "z != null").unwrap().result,
        "false",
        "null handle != null literal must evaluate to false"
    );

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn evaluate_subclass_own_field_via_inheritance_offset() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // Dog inherits Animal (1 inherited field _name), and adds own field _breed.
    // The C VM lays out Dog fields as: [0]=_name (inherited), [1]=_breed (own).
    // `d.breed` resolves via find_field which applies the inheritance offset so
    // that CLASS_FIELDS["Dog"]=["_breed"] correctly maps to fields[1].
    //
    // Line map (1-indexed):
    //  1  class Animal {
    //  2    construct new(name) {
    //  3      _name = name
    //  4    }
    //  5  }
    //  6  class Dog is Animal {
    //  7    construct new(name, breed) {
    //  8      super(name)
    //  9      _breed = breed
    // 10    }
    // 11  }
    // 12  {
    // 13    var d = Dog.new("Rex", "Lab")
    // 14    System.print(d)   ← breakpoint
    // 15  }
    let src = "\
class Animal {
  construct new(name) {
_name = name
  }
}
class Dog is Animal {
  construct new(name, breed) {
super(name)
_breed = breed
  }
}
{
  var d = Dog.new(\"Rex\", \"Lab\")
  System.print(d)
}
";
    let (session, hook) = DebugSession::new(HashSet::from([14]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(14));
    let frames = session.stack_trace(1);
    let top = frames[0].id;

    let outcome = session.evaluate(top, "d.breed").unwrap();
    assert_eq!(
        outcome.result, "\"Lab\"",
        "d.breed must return the own field _breed value"
    );

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn evaluate_map_string_key_subscript() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // Map subscript via evaluate: `m["k"]` where m = {"k": 7}.
    // Proves the map-key path in index_value: the rendered key "\"k\""
    // matches the rendered map entry key and returns the value 7.
    //
    // Line map (1-indexed):
    //  1  {
    //  2    var m = {"k": 7}
    //  3    System.print(m)   ← breakpoint
    //  4  }
    let src = "{\n  var m = {\"k\": 7}\n  System.print(m)\n}\n";
    let (session, hook) = DebugSession::new(HashSet::from([3]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(3));
    let frames = session.stack_trace(1);
    let top = frames[0].id;

    assert_eq!(
        session.evaluate(top, "m[\"k\"]").unwrap().result,
        "7",
        "map subscript with string key must return the value"
    );

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn plain_breakpoint_still_stops_with_reason() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    let (session, hook) = DebugSession::new(HashSet::from([2]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(2));
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn conditional_breakpoint_stops_only_when_true() {
    use super::{BreakpointSpec, Breakpoints};
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    // Loop body line 2; condition `i == 2` should stop only when i==2.
    let src = "for (i in 0..4) {\n  System.print(i)\n}\n";
    // Build a spec map with a condition on line 2.
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(
        ("main".to_string(), 2),
        BreakpointSpec::with_condition("i == 2"),
    );
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    // First (and only) stop is the i==2 iteration.
    assert_eq!(session.wait_stopped(), Some(2));
    // Confirm the value of i is 2 there.
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let s = session.scopes(top);
    let vars = session.variables(s[0].var_ref);
    assert!(vars.iter().any(|v| v.name == "i" && v.value == "2"));
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn evaluate_operators() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    let src = "\
{
  var n = 41
  var s = \"hi\"
  var flag = false
  System.print(n)
}
";
    let (session, hook) = DebugSession::new(HashSet::from([5]));
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    assert_eq!(session.wait_stopped(), Some(5));
    let frames = session.stack_trace(1);
    let top = frames[0].id;

    assert_eq!(session.evaluate(top, "n + 1").unwrap().result, "42");
    assert_eq!(session.evaluate(top, "n > 5").unwrap().result, "true");
    assert_eq!(session.evaluate(top, "n == 41").unwrap().result, "true");
    assert_eq!(session.evaluate(top, "!flag").unwrap().result, "true");
    assert_eq!(session.evaluate(top, "s == \"hi\"").unwrap().result, "true");
    assert!(session.evaluate(top, "n + s").is_err()); // type mismatch

    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn logpoint_emits_output_and_does_not_stop() {
    use super::{BreakpointSpec, Breakpoints, DebugStop};
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "for (i in 0..2) {\n  System.print(i)\n}\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(
        ("main".to_string(), 2),
        BreakpointSpec::with_log("i is {i}"),
    );
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    let mut logs: Vec<String> = Vec::new();
    let mut stops = 0;
    loop {
        match session.wait_event() {
            DebugStop::Output { text, .. } => logs.push(text),
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Terminated => break,
        }
    }
    assert_eq!(stops, 0, "logpoint must not stop");
    assert!(logs.iter().any(|l| l.contains("i is 0")));
    assert!(logs.iter().any(|l| l.contains("i is 1")));
    assert!(handle.join().unwrap());
}

#[test]
fn broken_condition_warns_once_and_does_not_stop() {
    use super::{BreakpointSpec, Breakpoints, DebugStop};
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "for (i in 0..3) {\n  System.print(i)\n}\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(
        ("main".to_string(), 2),
        BreakpointSpec::with_condition("nope > 0"),
    ); // unknown var
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    // Pump events: expect exactly one Output (the warning), then Terminated; never Stopped.
    let mut warnings = 0;
    let mut stops = 0;
    loop {
        match session.wait_event() {
            DebugStop::Output { text, .. } => {
                if text.contains("condition") {
                    warnings += 1;
                }
            }
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Terminated => break,
        }
    }
    assert_eq!(stops, 0, "broken condition must not stop");
    assert_eq!(warnings, 1, "must warn exactly once");
    assert!(handle.join().unwrap());
}

#[test]
fn uncaught_error_stops_with_exception_reason_when_all_filter_set() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // List subscript out of bounds is a deterministic runtime error.
    let src = "var a = [1, 2, 3]\na[10]\n";
    let bps = Breakpoints::new(HashSet::new());
    let filters = ExceptionFilters::new();
    filters.set(true, false); // `all`
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        filters.clone(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    // The first event is an exception stop.
    match session.wait_event() {
        DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
        other => panic!("expected exception stop, got {other:?}"),
    }
    // The error is inspectable: a non-empty stack and a rendered error message.
    assert!(!session.stack_trace(1).is_empty());
    let info = session.exception_info();
    assert!(info.contains("bounds"), "error message was: {info}");
    // Resume → the uncaught error terminates the program.
    session.resume();
    assert!(
        !handle.join().unwrap(),
        "uncaught error should fail interpret"
    );
}

#[test]
fn pause_stops_at_next_line() {
    use super::{Breakpoints, DebugStop, Pause};
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    let bps = Breakpoints::new(HashSet::new());
    let pause = Pause::new();
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        pause.clone(),
        ExceptionFilters::new(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    // Request a pause up front; the first line should stop with reason "pause".
    pause.request();
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", "var a = 1\nvar b = 2\nvar c = 3");
        vm.detach_debugger();
        r.is_ok()
    });
    match session.wait_event() {
        DebugStop::Stopped { reason, .. } => assert_eq!(reason, "pause"),
        other => panic!("expected pause stop, got {other:?}"),
    }
    session.resume();
    assert!(handle.join().unwrap());
}

#[test]
fn caught_error_does_not_stop_under_uncaught_filter() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // The subscript error is caught by Fiber.try; the program then completes.
    let src =
        "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let filters = ExceptionFilters::new();
    filters.set(false, true); // uncaught only
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        filters.clone(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    // No stop — the caught error is filtered out; program runs to completion.
    let mut stops = 0;
    loop {
        match session.wait_event() {
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Output { .. } => {}
            DebugStop::Terminated => break,
        }
    }
    assert_eq!(stops, 0, "caught error must not stop under uncaught filter");
    assert!(
        handle.join().unwrap(),
        "caught error: program should succeed"
    );
}

#[test]
fn caught_error_stops_under_all_filter() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    let src =
        "var f = Fiber.new {\n  var a = [1]\n  a[9]\n}\nf.try()\nSystem.print(\"recovered\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let filters = ExceptionFilters::new();
    filters.set(true, false); // all
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        filters.clone(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    match session.wait_event() {
        DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
        other => panic!("expected exception stop, got {other:?}"),
    }
    session.resume();
    // Drain to termination; the caught error means the program still succeeds.
    loop {
        match session.wait_event() {
            DebugStop::Stopped { .. } => session.resume(),
            DebugStop::Output { .. } => {}
            DebugStop::Terminated => break,
        }
    }
    assert!(handle.join().unwrap());
}

#[test]
fn uncaught_error_stops_under_uncaught_filter() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    let src = "var a = [1, 2, 3]\na[10]\n";
    let bps = Breakpoints::new(HashSet::new());
    let filters = ExceptionFilters::new();
    filters.set(false, true); // uncaught only
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        filters.clone(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    match session.wait_event() {
        DebugStop::Stopped { reason, .. } => assert_eq!(reason, "exception"),
        other => panic!("expected exception stop, got {other:?}"),
    }
    session.resume();
    assert!(!handle.join().unwrap());
}

#[test]
fn both_filters_off_never_stops_on_uncaught_error() {
    use crate::vm::CWrenVm;
    use std::collections::HashSet;
    // An uncaught runtime error with both exception filters off must NOT stop —
    // the debugger is behaviorally transparent to errors when disabled.
    let src = "var a = [1, 2, 3]\na[10]\n";
    let bps = Breakpoints::new(HashSet::new());
    let filters = ExceptionFilters::new(); // both off (default)
    let (session, hook) = DebugSession::new_with_handles(
        bps,
        Pause::new(),
        filters.clone(),
        Detach::new(),
        FunctionBreakpoints::new(),
    );
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let r = vm.interpret("main", src);
        vm.detach_debugger();
        r.is_ok()
    });
    let mut stops = 0;
    loop {
        match session.wait_event() {
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Output { .. } => {}
            DebugStop::Terminated => break,
        }
    }
    assert_eq!(stops, 0, "filters off must never stop on an error");
    assert!(
        !handle.join().unwrap(),
        "the uncaught error still terminates the program"
    );
}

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
    let frames = session.stack_trace(1);
    assert!(!frames.is_empty());
    assert_eq!(
        frames[0].module, "main",
        "top frame module should be the program module"
    );
    session.resume();
    handle.join().unwrap();
}

#[test]
fn breakpoint_in_imported_module_stops_there() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::HashMap;
    // main imports lib; lib's module body runs during import. A breakpoint
    // keyed to module "lib" line 2 must fire inside lib.
    let lib_src = "System.print(\"in lib\")\nvar z = 1 + 1\n";
    let main_src = "import \"lib\"\nSystem.print(\"in main\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("lib".to_string(), 2), BreakpointSpec::plain());
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::with_modules(
            |_| {},
            |_importer: &str, name: &str| Some(name.to_string()),
            move |name: &str| {
                if name == "lib" {
                    Some("System.print(\"in lib\")\nvar z = 1 + 1\n".to_string())
                } else {
                    None
                }
            },
        );
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", main_src);
        vm.detach_debugger();
        let _ = lib_src; // keep the reference local for clarity
    });
    assert_eq!(session.wait_stopped(), Some(2));
    let frames = session.stack_trace(1);
    assert_eq!(frames[0].module, "lib", "should be stopped inside lib");
    session.resume();
    handle.join().unwrap();
}

#[test]
fn set_for_module_replaces_only_that_module() {
    use super::BreakpointSpec;
    use std::collections::HashMap;
    let bps = Breakpoints::new(HashSet::new());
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

#[test]
fn threads_lists_current_and_caller_fibers() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    // worker.call() runs the worker fiber with main as its caller; the
    // breakpoint on line 3 stops inside the worker.
    let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("main".to_string(), 3), BreakpointSpec::plain());
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", src);
        vm.detach_debugger();
    });
    assert_eq!(session.wait_stopped(), Some(3));
    let threads = session.threads();
    assert_eq!(
        threads.len(),
        2,
        "current worker (id 1) + caller main (id 2)"
    );
    assert_eq!(threads[0].id, 1);
    assert_eq!(threads[1].id, 2);
    session.resume();
    handle.join().unwrap();
}

#[test]
fn threads_single_fiber_returns_one() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "var a = 1\nvar b = 2\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("main".to_string(), 2), BreakpointSpec::plain());
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", src);
        vm.detach_debugger();
    });
    assert_eq!(session.wait_stopped(), Some(2));
    let threads = session.threads();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].id, 1);
    session.resume();
    handle.join().unwrap();
}

#[test]
fn scopes_still_read_current_fiber_locals() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "var a = 1\nvar b = 2\nSystem.print(a)\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("main".to_string(), 3), BreakpointSpec::plain());
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", src);
        vm.detach_debugger();
    });
    assert_eq!(session.wait_stopped(), Some(3));
    let frames = session.stack_trace(1);
    let top = frames[0].id;
    let scopes = session.scopes(top);
    let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
    let vars = session.variables(module_ref);
    assert!(vars.iter().any(|v| v.name == "a"));
    session.resume();
    handle.join().unwrap();
}

#[test]
fn caller_fiber_stack_and_locals_are_inspectable() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    let src = "var worker = Fiber.new {\n  var x = 42\n  System.print(x)\n}\nworker.call()\nSystem.print(\"done\")\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(("main".to_string(), 3), BreakpointSpec::plain());
    bps.set(map);
    let (session, hook) = DebugSession::new_with_breakpoints(bps);
    let handle = std::thread::spawn(move || {
        let mut vm = CWrenVm::new(|_| {});
        vm.attach_debugger(hook);
        let _ = vm.interpret("main", src);
        vm.detach_debugger();
    });
    assert_eq!(session.wait_stopped(), Some(3));
    // Thread 1 = worker (current), thread 2 = main (caller).
    let worker_frames = session.stack_trace(1);
    assert!(!worker_frames.is_empty());
    let main_frames = session.stack_trace(2);
    assert!(!main_frames.is_empty(), "caller fiber must have frames");
    // The caller (main) is suspended at the `worker.call()` line (5).
    assert_eq!(main_frames[0].line, 5);
    // Inspect the caller's Module scope — it holds `worker`.
    let main_top = main_frames[0].id;
    let scopes = session.scopes(main_top);
    let module_ref = scopes.iter().find(|s| s.name == "Module").unwrap().var_ref;
    let vars = session.variables(module_ref);
    assert!(
        vars.iter().any(|v| v.name == "worker"),
        "caller's module var visible"
    );
    session.resume();
    handle.join().unwrap();
}

#[test]
fn hit_condition_eq_stops_only_on_nth() {
    use super::BreakpointSpec;
    use crate::vm::CWrenVm;
    use std::collections::{HashMap, HashSet};
    // Loop body line 2; hitCondition "3" stops only on the 3rd iteration.
    let src = "for (i in 0..5) {\n  System.print(i)\n}\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(
        ("main".to_string(), 2),
        BreakpointSpec::plain().with_hit_condition("3"),
    );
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
    assert!(
        vars.iter().any(|v| v.name == "i" && v.value == "2"),
        "3rd hit → i==2; got {vars:?}"
    );
    // No second stop: resume drains to completion.
    session.resume();
    let mut extra = 0;
    loop {
        match session.wait_event() {
            DebugStop::Stopped { .. } => {
                extra += 1;
                session.resume();
            }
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
    // `0..5` is an inclusive Wren range → 6 iterations (i = 0..=5).
    let src = "for (i in 0..5) {\n  System.print(i)\n}\n";
    let bps = Breakpoints::new(HashSet::new());
    let mut map: HashMap<(String, i32), BreakpointSpec> = HashMap::new();
    map.insert(
        ("main".to_string(), 2),
        BreakpointSpec::plain().with_hit_condition("%2"),
    );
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
            DebugStop::Stopped { .. } => {
                stops += 1;
                session.resume();
            }
            DebugStop::Output { .. } => {}
            DebugStop::Terminated => break,
        }
    }
    // 6 iterations, every 2nd hit → stops on hits 2,4,6 = 3 stops.
    assert_eq!(stops, 3, "hitCondition %2 over 6 hits → 3 stops");
    handle.join().unwrap();
}
