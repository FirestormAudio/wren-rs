//! Foreign class example using the C backend.
//!
//! This is the C-backend equivalent of `wren/examples/foreign_example.rs`.
//! The foreign class code is identical — only the VM construction differs.

use wren_core::foreign::{
    ForeignClassRegistry, ForeignMethodRegistry, FromSlot, ToSlot, WrenForeign, WrenSlotApi,
};
use wren_core::objects::ForeignMethodFn;
use wren_core::vm::CWrenVm;
use wren_core::{WrenError, WrenResult};

/// A simple Counter class demonstrating foreign classes.
#[derive(Default)]
struct Counter {
    value: f64,
}

impl WrenForeign for Counter {
    fn allocate(_vm: &dyn WrenSlotApi) -> WrenResult<Self> {
        println!("Creating Counter");
        Ok(Counter { value: 0.0 })
    }

    fn class_name() -> &'static str {
        "Counter"
    }
}

// Manual method implementations — identical to the WrenVm version.

fn counter_increment(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    unsafe {
        let counter_ptr = vm.get_slot_foreign(0);
        if counter_ptr.is_null() {
            return Err(WrenError::Foreign("Expected Counter in slot 0".to_string()));
        }
        let counter = &mut *(counter_ptr as *mut Counter);
        let amount = f64::from_slot(vm, 1)?;
        counter.value += amount;
    }
    Ok(())
}

fn counter_value(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    unsafe {
        let counter_ptr = vm.get_slot_foreign(0);
        if counter_ptr.is_null() {
            return Err(WrenError::Foreign("Expected Counter in slot 0".to_string()));
        }
        let counter = &*(counter_ptr as *const Counter);
        counter.value.to_slot(vm, 0)?;
    }
    Ok(())
}

fn counter_reset(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    unsafe {
        let counter_ptr = vm.get_slot_foreign(0);
        if counter_ptr.is_null() {
            return Err(WrenError::Foreign("Expected Counter in slot 0".to_string()));
        }
        let counter = &mut *(counter_ptr as *mut Counter);
        counter.value = 0.0;
    }
    Ok(())
}

fn counter_allocator(vm: &dyn WrenSlotApi) -> WrenResult<()> {
    let counter = Counter::allocate(vm)?;
    let size = size_of::<Counter>();
    let data = unsafe { vm.set_slot_new_foreign(0, 0, size) };
    unsafe {
        std::ptr::write(data as *mut Counter, counter);
    }
    Ok(())
}

fn main() {
    println!("=== Wren Foreign Functions Example (C Backend) ===\n");

    // Build registries — same as the WrenVm version.
    let mut method_registry = ForeignMethodRegistry::new();
    method_registry.register(
        "main",
        "Counter",
        false,
        "increment(_)",
        ForeignMethodFn::Plain(counter_increment),
    );
    method_registry.register(
        "main",
        "Counter",
        false,
        "value",
        ForeignMethodFn::Plain(counter_value),
    );
    method_registry.register(
        "main",
        "Counter",
        false,
        "reset()",
        ForeignMethodFn::Plain(counter_reset),
    );

    let mut class_registry = ForeignClassRegistry::new();
    class_registry.register(
        "main",
        "Counter",
        ForeignMethodFn::Plain(counter_allocator),
        None,
    );

    // Create C-backend VM with foreign registries.
    let mut vm = CWrenVm::with_foreign(
        |text| print!("{text}"),
        None,
        None,
        method_registry,
        class_registry,
    );

    let result = vm.interpret(
        "main",
        r#"
        foreign class Counter {
            construct new() {}
            foreign increment(amount)
            foreign reset()
            foreign value
        }

        System.print("=== Testing Counter ===")
        var counter = Counter.new()

        counter.increment(5)
        System.print("After increment(5): %(counter.value)")

        counter.increment(3)
        System.print("After increment(3): %(counter.value)")

        counter.reset()
        System.print("After reset(): %(counter.value)")
    "#,
    );

    match result {
        Ok(()) => println!("\n✓ Foreign function example completed successfully!"),
        Err(e) => eprintln!("\n✗ Error: {e:?}"),
    }
}
