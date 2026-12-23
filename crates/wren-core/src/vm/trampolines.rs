//! Calling Rust foreign methods from the C VM.
//!
//! The C VM stores a C function pointer for each foreign method, which has no
//! room for the state of a Rust closure. So the pointers it gets here are really
//! pointers to a [`BoundMethod`], and `build.rs` makes the VM pass them to
//! [`call_foreign`] instead of calling them.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::error::{WrenError, WrenResult};
use crate::foreign::binding::Call;
use crate::foreign::{Lent, RawVm, WrenSlotApi, WrenType};
use crate::objects::ForeignMethodFn;

use super::ffi;

/// Something the C VM can call as a foreign method.
pub(super) enum BoundMethod {
    /// A method registered by the host.
    Rust(ForeignMethodFn),
    /// A method of one of the optional modules that are written in C.
    BuiltIn(BuiltIn),
}

/// A C function that a script can call directly, with any arguments. It does
/// not check them.
pub(super) struct BuiltIn {
    pub(super) function: unsafe extern "C" fn(*mut ffi::WrenVM),
    /// What the first slots must hold.
    pub(super) slots: &'static [WrenType],
    /// What all slots after these must hold, unless that does not matter.
    pub(super) rest: Option<WrenType>,
    /// Whether it looks up the module it was called from.
    pub(super) needs_caller: bool,
}

impl BuiltIn {
    fn call(&self, vm: &CSlotApi) -> WrenResult<()> {
        for slot in 0..vm.get_slot_count() {
            // The receiver of a static method is the class.
            if let Some(expected) = self.slots.get(slot).copied().or(self.rest) {
                vm.expect_slot_type(slot, expected)?;
            }
        }
        // SAFETY: a foreign method is running, and the slots hold what the
        // function expects.
        unsafe {
            if self.needs_caller && !ffi::shimHasCallingModule(vm.vm) {
                let message = "this has to be called from a method".to_string();
                return Err(WrenError::Foreign(message));
            }
            (self.function)(vm.vm);
        }
        Ok(())
    }
}

/// What a foreign method is bound by: module, class, whether it is static, and
/// signature. An allocator has no signature. The last is whether the module is a
/// built-in one, and not another with the same name.
pub(super) type MethodKey = (String, String, bool, Option<String>, bool);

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
/// foreign method call with the `count` slots at `slots`.
pub(super) unsafe extern "C" fn call_foreign(
    vm: *mut ffi::WrenVM,
    method: *const c_void,
    slots: *const u64,
    count: c_int,
) {
    let method = unsafe { &*method.cast::<BoundMethod>() };
    let slot_api = CSlotApi { vm };
    // A panic must not unwind into C, so it aborts the fiber like an error does.
    let result = catch_unwind(AssertUnwindSafe(|| match method {
        BoundMethod::Rust(ForeignMethodFn::Typed(method)) => {
            // SAFETY: the VM waits for this call, and there always is a receiver.
            method.run(unsafe { Call::new(vm, slots, count as usize) })
        }
        BoundMethod::Rust(method) => method.call(&slot_api),
        BoundMethod::BuiltIn(method) => method.call(&slot_api),
    }))
    .unwrap_or_else(|_| Err(WrenError::Foreign("foreign method panicked".to_string())));
    if let Err(error) = result {
        let message = match error {
            WrenError::Foreign(message) => message,
            error => error.to_string(),
        };
        slot_api.set_slot_string(0, &message);
        slot_api.abort_fiber(0);
    }
}
/// The slot API handed to a foreign method for the duration of one call.
pub(crate) struct CSlotApi {
    pub(crate) vm: *mut ffi::WrenVM,
}

impl RawVm for CSlotApi {
    fn raw_vm(&self) -> *mut ffi::WrenVM {
        self.vm
    }

    fn lend(&self) -> Lent<'_> {
        Lent::new(None)
    }
}

impl WrenSlotApi for CSlotApi {}
