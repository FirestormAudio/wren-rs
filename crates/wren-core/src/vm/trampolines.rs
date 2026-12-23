//! Calling Rust foreign methods from the C VM.
//!
//! The C VM stores a C function pointer for each foreign method, which has no
//! room for the state of a Rust closure. So the pointers it gets here are really
//! pointers to a [`BoundMethod`], and `build.rs` makes the VM pass them to
//! [`call_foreign`] instead of calling them.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::error::WrenError;
use crate::foreign::{RawVm, WrenSlotApi};
use crate::objects::ForeignMethodFn;

use super::ffi;

/// Something the C VM can call as a foreign method.
pub(super) enum BoundMethod {
    /// A method registered by the host.
    Rust(ForeignMethodFn),
    /// A method of one of the optional modules that are written in C.
    C(unsafe extern "C" fn(*mut ffi::WrenVM)),
}

/// What a foreign method is bound by: module, class, whether it is static, and
/// signature. An allocator has no signature.
pub(super) type MethodKey = (String, String, bool, Option<String>);

/// The foreign methods a VM has bound. It has to outlive the VM.
#[derive(Default)]
pub(super) struct BoundMethods {
    /// Boxed because the VM points to them. Entries are never replaced, since
    /// evaluating a class declaration again binds the same methods.
    methods: HashMap<MethodKey, Box<BoundMethod>>,
}

impl BoundMethods {
    /// The pointer that stands for `key` in the C VM. `find` looks the method up
    /// the first time.
    pub(super) fn bind(
        &mut self,
        key: MethodKey,
        find: impl FnOnce() -> Option<BoundMethod>,
    ) -> ffi::WrenForeignMethodFn {
        let method: *const BoundMethod = match self.methods.get(&key) {
            Some(method) => &raw const **method,
            None => {
                let method = Box::new(find()?);
                &raw const **self.methods.entry(key).or_insert(method)
            }
        };
        // SAFETY: the pointer is not null. It is never called: the VM only
        // passes it to `call_foreign`.
        Some(unsafe {
            std::mem::transmute::<*const BoundMethod, unsafe extern "C" fn(*mut ffi::WrenVM)>(
                method,
            )
        })
    }
}

/// Call a foreign method on behalf of the C VM.
///
/// # Safety
/// `method` must come from the [`BoundMethods`] of `vm`, which must be in a
/// foreign method call.
pub(super) unsafe extern "C" fn call_foreign(vm: *mut ffi::WrenVM, method: *const c_void) {
    let method = match unsafe { &*method.cast::<BoundMethod>() } {
        BoundMethod::Rust(method) => method,
        BoundMethod::C(method) => return unsafe { method(vm) },
    };

    let slot_api = CSlotApi { vm };
    // A panic must not unwind into C, so it aborts the fiber like an error does.
    let result = catch_unwind(AssertUnwindSafe(|| method.call(&slot_api)))
        .unwrap_or_else(|_| Err(WrenError::Foreign("foreign method panicked".to_string())));
    if let Err(e) = result {
        slot_api.set_slot_string(0, &e.to_string());
        slot_api.abort_fiber(0);
    }
}
/// The slot API handed to a foreign method for the duration of one call.
struct CSlotApi {
    vm: *mut ffi::WrenVM,
}

impl RawVm for CSlotApi {
    fn raw_vm(&self) -> *mut ffi::WrenVM {
        self.vm
    }
}

impl WrenSlotApi for CSlotApi {}
