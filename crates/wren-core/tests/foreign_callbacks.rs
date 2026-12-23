//! Tests for storing a wren `Fn` handle in a foreign method and invoking it
//! later from host (top-level) context via the `WrenSlotApi` call/handle API.
//!
//! This is the pattern deluge needs for Metro timers and Midi/pad handlers:
//! a foreign method captures a callback `Fn`, and the host loop fires it later.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenSlotApi};
use wren_core::vm::{ffi, CWrenVm};
use wren_core::ForeignMethodFn;

#[test]
fn foreign_method_stores_fn_handle_and_host_invokes_it() {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();

    // Shared slot where the foreign method stashes the captured Fn handle.
    // The VM is single-threaded, so a plain `Rc<RefCell<..>>` is fine.
    let stored: Rc<RefCell<Option<*mut ffi::WrenHandle>>> = Rc::new(RefCell::new(None));
    let stored_cb = stored.clone();

    let mut method_registry = ForeignMethodRegistry::new();
    method_registry.register(
        "main",
        "Events",
        true,
        "on(_)",
        ForeignMethodFn::Closure(Rc::new(move |vm: &dyn WrenSlotApi| {
            // Capture the Fn passed in slot 1 as a GC-protected handle so it
            // survives past the end of this foreign call.
            let handle = vm.get_slot_handle(1);
            *stored_cb.borrow_mut() = Some(handle);
            Ok(())
        })),
    );

    let class_registry = ForeignClassRegistry::new();

    let mut vm = CWrenVm::with_foreign(
        move |text| out.lock().unwrap().push_str(text),
        None,
        None,
        method_registry,
        class_registry,
    );

    let script = r#"
        class Events {
            foreign static on(fn)
        }
        Events.on(Fn.new {
            System.print("callback fired")
        })
    "#;

    vm.interpret("main", script)
        .expect("interpret should succeed");

    // The callback has only been *stored*, not run yet.
    assert_eq!(output.lock().unwrap().as_str(), "");

    // Now invoke it from host (top-level) context — the supported pattern.
    let fn_handle = stored.borrow().expect("foreign method stored a handle");
    vm.ensure_slots(1);
    let call_handle = vm.make_call_handle("call()");
    assert!(!call_handle.is_null(), "make_call_handle returned null");
    // SAFETY: both handles belong to this VM and are still held.
    unsafe { vm.set_slot_handle(0, fn_handle) };
    unsafe { vm.call(call_handle) }.expect("call should succeed");

    assert_eq!(output.lock().unwrap().as_str(), "callback fired\n");

    // Invoke it a second time to prove the handle is reusable.
    vm.ensure_slots(1);
    // SAFETY: both handles belong to this VM and are still held.
    unsafe { vm.set_slot_handle(0, fn_handle) };
    unsafe { vm.call(call_handle) }.expect("second call should succeed");
    assert_eq!(
        output.lock().unwrap().as_str(),
        "callback fired\ncallback fired\n"
    );

    // Release the handles so their referents can be collected.
    // SAFETY: neither handle is used again.
    unsafe {
        vm.release_handle(call_handle);
        vm.release_handle(fn_handle);
    }
}
