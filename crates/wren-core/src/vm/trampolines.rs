//! Trampoline pool for foreign method dispatch.
//!
//! The C Wren VM calls foreign methods via C function pointers. Since those
//! pointers cannot carry per-method state, this module maintains a static pool
//! of unique trampolines — one per registered method index — each of which
//! dispatches to the corresponding slot in a thread-local dispatch table.
//!
//! Registered slots are freed when a [`super::CWrenVm`] is dropped (via
//! [`release_vm_slots`]) and can be reused by future VMs, preventing unbounded
//! growth in long-lived processes that create and destroy many VMs.

use std::ffi::{CStr, CString};
use std::os::raw::c_int;

use crate::error::WrenError;
use crate::foreign::{WrenSlotApi, WrenType};
use crate::objects::{FinalizerFn, ForeignMethodFn};

use super::ffi;

// ── Pool constants ─────────────────────────────────────────────────────

const TRAMPOLINE_POOL_SIZE: usize = 256;
const FINALIZER_POOL_SIZE: usize = 64;

// ── Thread-local dispatch tables ──────────────────────────────────────
//
// Thread-local because `ForeignMethodFn` may contain `Rc` (not `Send`),
// and Wren VMs are single-threaded.
//
// Slots are `Option<_>` so they can be cleared when a VM is dropped and
// reused by later VMs created on the same thread.
thread_local! {
    static FOREIGN_METHODS: std::cell::RefCell<Vec<Option<ForeignMethodFn>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Free-list of method slots available for reuse.
    static FREE_METHOD_SLOTS: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static FINALIZERS: std::cell::RefCell<Vec<Option<FinalizerFn>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Free-list of finalizer slots available for reuse.
    static FREE_FINALIZER_SLOTS: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

// ── Registration ───────────────────────────────────────────────────────

fn register_foreign_dispatch(method: ForeignMethodFn) -> Option<usize> {
    let free_idx = FREE_METHOD_SLOTS.with(|f| f.borrow_mut().pop());
    FOREIGN_METHODS.with(|methods| {
        let mut methods = methods.borrow_mut();
        if let Some(idx) = free_idx {
            methods[idx] = Some(method);
            return Some(idx);
        }
        let idx = methods.len();
        if idx >= TRAMPOLINE_POOL_SIZE {
            return None;
        }
        methods.push(Some(method));
        Some(idx)
    })
}

fn register_finalizer_dispatch(finalizer: FinalizerFn) -> Option<usize> {
    let free_idx = FREE_FINALIZER_SLOTS.with(|f| f.borrow_mut().pop());
    FINALIZERS.with(|finalizers| {
        let mut finalizers = finalizers.borrow_mut();
        if let Some(idx) = free_idx {
            finalizers[idx] = Some(finalizer);
            return Some(idx);
        }
        let idx = finalizers.len();
        if idx >= FINALIZER_POOL_SIZE {
            return None;
        }
        finalizers.push(Some(finalizer));
        Some(idx)
    })
}

/// Register a foreign method and return `(c_fn_ptr, dispatch_index)`.
///
/// Returns `None` and logs an error when the trampoline pool is exhausted.
pub(super) fn register_c_foreign_method(
    method: ForeignMethodFn,
) -> Option<(unsafe extern "C" fn(*mut ffi::WrenVM), usize)> {
    match register_foreign_dispatch(method) {
        Some(idx) => Some((TRAMPOLINE_POOL[idx], idx)),
        None => {
            log::error!(
                "Foreign method trampoline pool exhausted ({TRAMPOLINE_POOL_SIZE} slots). \
                 Method not bound."
            );
            None
        }
    }
}

/// Register a finalizer and return `(c_fn_ptr, dispatch_index)`.
///
/// Returns `None` and logs an error when the finalizer pool is exhausted.
pub(super) fn register_c_finalizer(
    finalizer: FinalizerFn,
) -> Option<(unsafe extern "C" fn(*mut std::ffi::c_void), usize)> {
    match register_finalizer_dispatch(finalizer) {
        Some(idx) => Some((FINALIZER_POOL[idx], idx)),
        None => {
            log::error!(
                "Finalizer trampoline pool exhausted ({FINALIZER_POOL_SIZE} slots). \
                 Finalizer not bound."
            );
            None
        }
    }
}

/// Release method and finalizer slots back to their free-lists.
///
/// Call this from `CWrenVm::drop` *after* `wrenFreeVM`, ensuring no
/// trampolines can fire for the freed slots before they are reused.
pub(super) fn release_vm_slots(method_indices: Vec<usize>, finalizer_indices: Vec<usize>) {
    FOREIGN_METHODS.with(|m| {
        let mut m = m.borrow_mut();
        for idx in &method_indices {
            m[*idx] = None;
        }
    });
    FREE_METHOD_SLOTS.with(|f| f.borrow_mut().extend(method_indices));

    FINALIZERS.with(|fin| {
        let mut fin = fin.borrow_mut();
        for idx in &finalizer_indices {
            fin[*idx] = None;
        }
    });
    FREE_FINALIZER_SLOTS.with(|f| f.borrow_mut().extend(finalizer_indices));
}

// ── Dispatch ──────────────────────────────────────────────────────────

/// Dispatch a foreign method call from a C trampoline.
///
/// # Safety
/// `vm` must be a valid C Wren VM pointer in a foreign method call.
unsafe fn dispatch_foreign_method(vm: *mut ffi::WrenVM, idx: usize) {
    let method = FOREIGN_METHODS.with(|methods| methods.borrow()[idx].clone());
    let Some(method) = method else {
        log::error!("dispatch_foreign_method: slot {idx} is empty (use-after-free)");
        return;
    };

    // Create a temporary slot API wrapper over the C VM.
    let slot_api = CSlotApi { vm };
    if let Err(e) = method.call(&slot_api) {
        // Convert Rust error to Wren fiber abort.
        let msg = format!("{e}");
        let c_msg =
            CString::new(msg).unwrap_or_else(|_| CString::new("foreign method error").unwrap());
        unsafe {
            ffi::wrenEnsureSlots(vm, 1);
            ffi::wrenSetSlotString(vm, 0, c_msg.as_ptr());
            ffi::wrenAbortFiber(vm, 0);
        }
    }
}

/// Dispatch a finalizer call from a C trampoline.
///
/// # Safety
/// `data` must be a valid foreign data pointer.
unsafe fn dispatch_finalizer(data: *mut std::ffi::c_void, idx: usize) {
    let finalizer = FINALIZERS.with(|f| f.borrow()[idx].clone());
    let Some(finalizer) = finalizer else {
        log::error!("dispatch_finalizer: slot {idx} is empty (use-after-free)");
        return;
    };
    finalizer(data as *mut u8);
}

// ── Trampoline pool ───────────────────────────────────────────────────
//
// We generate a fixed number of unique C function pointers, each
// dispatching to a different index in the dispatch table.

macro_rules! make_trampolines {
    ($($i:literal),* $(,)?) => {
        const TRAMPOLINE_POOL: [unsafe extern "C" fn(*mut ffi::WrenVM); TRAMPOLINE_POOL_SIZE] = [
            $(
                {
                    unsafe extern "C" fn trampoline(vm: *mut ffi::WrenVM) {
                        unsafe { dispatch_foreign_method(vm, $i) };
                    }
                    trampoline
                },
            )*
        ];
    }
}

macro_rules! make_finalizer_trampolines {
    ($($i:literal),* $(,)?) => {
        const FINALIZER_POOL: [unsafe extern "C" fn(*mut std::ffi::c_void); FINALIZER_POOL_SIZE] = [
            $(
                {
                    unsafe extern "C" fn trampoline(data: *mut std::ffi::c_void) {
                        unsafe { dispatch_finalizer(data, $i) };
                    }
                    trampoline
                },
            )*
        ];
    }
}

// Generate 256 method trampolines and 64 finalizer trampolines.
make_trampolines!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73,
    74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97,
    98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116,
    117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135,
    136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154,
    155, 156, 157, 158, 159, 160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173,
    174, 175, 176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191, 192,
    193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211,
    212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230,
    231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246, 247, 248, 249,
    250, 251, 252, 253, 254, 255
);

make_finalizer_trampolines!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63
);

// ── CSlotApi — lightweight WrenSlotApi over the C VM ──────────────────

/// Temporary slot API wrapper for C VM foreign method calls.
///
/// This implements `WrenSlotApi` by delegating directly to the C Wren
/// slot functions. It is constructed on-the-fly at each foreign call
/// boundary and is not stored persistently.
struct CSlotApi {
    vm: *mut ffi::WrenVM,
}

impl WrenSlotApi for CSlotApi {
    fn get_slot_count(&self) -> usize {
        unsafe { ffi::wrenGetSlotCount(self.vm) as usize }
    }

    fn ensure_slots(&self, count: usize) {
        unsafe { ffi::wrenEnsureSlots(self.vm, count as c_int) };
    }

    fn get_slot_bool(&self, slot: usize) -> crate::error::WrenResult<bool> {
        Ok(unsafe { ffi::wrenGetSlotBool(self.vm, slot as c_int) })
    }

    fn get_slot_double(&self, slot: usize) -> crate::error::WrenResult<f64> {
        Ok(unsafe { ffi::wrenGetSlotDouble(self.vm, slot as c_int) })
    }

    fn get_slot_string(&self, slot: usize) -> crate::error::WrenResult<String> {
        let ptr = unsafe { ffi::wrenGetSlotString(self.vm, slot as c_int) };
        if ptr.is_null() {
            return Err(WrenError::Foreign("null string in slot".to_string()));
        }
        Ok(unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .unwrap_or("")
            .to_string())
    }

    fn get_list_count(&self, slot: usize) -> usize {
        unsafe { ffi::wrenGetListCount(self.vm, slot as c_int) as usize }
    }

    fn get_list_element(&self, list_slot: usize, index: usize, elem_slot: usize) {
        unsafe {
            ffi::wrenGetListElement(
                self.vm,
                list_slot as c_int,
                index as c_int,
                elem_slot as c_int,
            );
        };
    }

    fn set_slot_bool(&self, slot: usize, value: bool) {
        unsafe { ffi::wrenSetSlotBool(self.vm, slot as c_int, value) };
    }

    fn set_slot_double(&self, slot: usize, value: f64) {
        unsafe { ffi::wrenSetSlotDouble(self.vm, slot as c_int, value) };
    }

    fn set_slot_null(&self, slot: usize) {
        unsafe { ffi::wrenSetSlotNull(self.vm, slot as c_int) };
    }

    fn set_slot_string(&self, slot: usize, value: &str) {
        let c_str = CString::new(value).unwrap_or_default();
        unsafe { ffi::wrenSetSlotString(self.vm, slot as c_int, c_str.as_ptr()) };
    }

    fn get_slot_type(&self, slot: usize) -> WrenType {
        let t = unsafe { ffi::wrenGetSlotType(self.vm, slot as c_int) };
        match t {
            ffi::CWrenType::Bool => WrenType::Bool,
            ffi::CWrenType::Num => WrenType::Num,
            ffi::CWrenType::Foreign => WrenType::Foreign,
            ffi::CWrenType::List => WrenType::List,
            ffi::CWrenType::Map => WrenType::Map,
            ffi::CWrenType::Null => WrenType::Null,
            ffi::CWrenType::String => WrenType::String,
            ffi::CWrenType::Unknown => WrenType::Unknown,
        }
    }

    unsafe fn set_slot_new_foreign(&self, slot: usize, class_slot: usize, size: usize) -> *mut u8 {
        unsafe {
            ffi::wrenSetSlotNewForeign(self.vm, slot as c_int, class_slot as c_int, size) as *mut u8
        }
    }

    unsafe fn get_slot_foreign(&self, slot: usize) -> *mut u8 {
        unsafe { ffi::wrenGetSlotForeign(self.vm, slot as c_int) as *mut u8 }
    }

    fn get_variable(&self, module: &str, name: &str, slot: usize) {
        let module_c = CString::new(module).unwrap_or_default();
        let name_c = CString::new(name).unwrap_or_default();
        unsafe { ffi::wrenGetVariable(self.vm, module_c.as_ptr(), name_c.as_ptr(), slot as c_int) };
    }

    fn abort_fiber(&self, slot: usize) {
        unsafe { ffi::wrenAbortFiber(self.vm, slot as c_int) };
    }

    fn make_call_handle(&self, signature: &str) -> *mut ffi::WrenHandle {
        let sig = CString::new(signature).unwrap_or_default();
        unsafe { ffi::wrenMakeCallHandle(self.vm, sig.as_ptr()) }
    }

    fn call(&self, method: *mut ffi::WrenHandle) -> crate::error::WrenResult<()> {
        // NOTE: `wrenCall` runs the interpreter on the top-level API stub
        // fiber and must NOT be invoked reentrantly from inside a foreign
        // method. See the trait doc on `WrenSlotApi::call`. `CSlotApi` is the
        // wrapper handed to foreign methods, so this delegation exists for
        // trait completeness; callers must ensure they are at host top level.
        match unsafe { ffi::wrenCall(self.vm, method) } {
            ffi::WrenInterpretResult::Success => Ok(()),
            ffi::WrenInterpretResult::CompileError => {
                Err(WrenError::Foreign("wrenCall: compile error".to_string()))
            }
            ffi::WrenInterpretResult::RuntimeError => {
                Err(WrenError::Foreign("wrenCall: runtime error".to_string()))
            }
        }
    }

    fn get_slot_handle(&self, slot: usize) -> *mut ffi::WrenHandle {
        unsafe { ffi::wrenGetSlotHandle(self.vm, slot as c_int) }
    }

    fn set_slot_handle(&self, slot: usize, handle: *mut ffi::WrenHandle) {
        unsafe { ffi::wrenSetSlotHandle(self.vm, slot as c_int, handle) };
    }

    fn release_handle(&self, handle: *mut ffi::WrenHandle) {
        if !handle.is_null() {
            unsafe { ffi::wrenReleaseHandle(self.vm, handle) };
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
