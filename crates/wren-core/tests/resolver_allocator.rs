//! The C VM frees the module name a resolver returns with its own allocator,
//! so that string must not come from Rust's global allocator. The allocator
//! here returns pointers `free` would reject.

use std::alloc::{GlobalAlloc, Layout, System};

use wren_core::vm::CWrenVm;

struct Offset;

fn padded(layout: Layout) -> (Layout, usize) {
    let pad = layout.align().max(16);
    let padded = Layout::from_size_align(layout.size() + pad, pad).expect("valid layout");
    (padded, pad)
}

// SAFETY: forwards to `System` with a larger block, undoing the offset on free.
unsafe impl GlobalAlloc for Offset {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let (padded, pad) = padded(layout);
        let block = unsafe { System.alloc(padded) };
        if block.is_null() {
            block
        } else {
            unsafe { block.add(pad) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let (padded, pad) = padded(layout);
        unsafe { System.dealloc(ptr.sub(pad), padded) };
    }
}

#[global_allocator]
static ALLOCATOR: Offset = Offset;

#[test]
fn resolved_module_names_survive_a_custom_allocator() {
    let mut vm = CWrenVm::with_modules(
        |_| {},
        |_, name| Some(format!("resolved/{name}")),
        |name| Some(format!("var Name = \"{name}\"")),
    );
    for i in 0..50 {
        vm.interpret(
            &format!("main{i}"),
            &format!("import \"m{i}\" for Name\nif (Name != \"resolved/m{i}\") Fiber.abort(Name)"),
        )
        .unwrap();
    }
}
