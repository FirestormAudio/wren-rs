//! Rust-idiomatic Foreign Function Interface
//!
//! This module provides traits and helpers for ergonomic FFI with Wren.
//! Use these instead of the low-level slot API for type-safe, idiomatic Rust code.

use std::any::TypeId;
use std::ffi::{c_void, CString};
use std::os::raw::c_int;

use crate::error::{WrenError, WrenResult};
use crate::objects::{FinalizerFn, ForeignMethodFn};
use crate::vm::ffi;
use hashbrown::HashMap;

// ── Shared types ────────────────────────────

/// Foreign class methods (allocator and optional finalizer)
///
/// Returned by the bind_foreign_class callback
pub struct ForeignClassMethods {
    /// Allocator function (required)
    /// Called when a foreign object is constructed via `new()`
    /// Should allocate and initialize the foreign data
    pub allocate: ForeignMethodFn,

    /// What happens when the object is garbage collected.
    pub finalize: Finalizer,
}

/// How the data of a garbage-collected foreign object is cleaned up.
#[derive(Clone)]
pub enum Finalizer {
    /// Nothing to do: the data is released without being looked at.
    None,
    /// A function that receives a pointer to the raw data. Used by classes
    /// whose allocator calls [`WrenSlotApi::set_slot_new_foreign`] itself.
    Raw(FinalizerFn),
    /// Drop the Rust value. Used by classes whose allocator goes through
    /// [`new_foreign`], such as those from [`ForeignClassRegistry::register_type`].
    DropValue,
}

/// Type of a value in a slot
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrenType {
    /// Boolean value (true or false)
    Bool,
    /// Numeric value (f64)
    Num,
    /// Foreign object with native data
    Foreign,
    /// List collection
    List,
    /// Map collection
    Map,
    /// Null value
    Null,
    /// String value
    String,
    /// Unknown/other object type
    Unknown,
}

impl WrenType {
    /// The type as it should appear in an error message.
    fn describe(self) -> &'static str {
        match self {
            Self::Bool => "a bool",
            Self::Num => "a number",
            Self::Foreign => "a foreign object",
            Self::List => "a list",
            Self::Map => "a map",
            Self::Null => "null",
            Self::String => "a string",
            Self::Unknown => "another object",
        }
    }
}

// ── Slot API trait ─────────────────────────────────────────────────────

/// Access to the C VM behind a [`WrenSlotApi`].
///
/// This is public only so that it can be a supertrait. It is not exported,
/// which keeps `WrenSlotApi` from being implemented outside this crate.
pub(crate) mod sealed {
    use crate::vm::ffi;

    pub trait RawVm {
        /// The live C VM. It is valid for as long as `self` is borrowed.
        fn raw_vm(&self) -> *mut ffi::WrenVM;
    }
}
pub(crate) use sealed::RawVm;

fn foreign_error<T>(message: String) -> WrenResult<T> {
    Err(WrenError::Foreign(message))
}

fn c_string(text: &str) -> WrenResult<CString> {
    CString::new(text).map_err(|_| WrenError::Foreign(format!("{text:?} contains a NUL byte")))
}

/// More slots than anything needs, and few enough for the size of the stack to
/// fit in a C int.
const MAX_SLOTS: usize = 1 << 24;

fn c_slot(slot: usize) -> c_int {
    assert!(slot <= MAX_SLOTS, "slot {slot} is out of range");
    slot as c_int
}

/// The number of parameters in the signature of a method.
fn parameter_count(signature: &str) -> usize {
    let list = if signature.starts_with('[') {
        signature
    } else {
        signature.find('(').map_or("", |start| &signature[start..])
    };
    list.matches('_').count()
}

/// Fail unless `slot` exists and holds something that can be a key in a map.
fn expect_map_key<V: WrenSlotApi + ?Sized>(vm: &V, slot: usize) -> WrenResult<()> {
    let count = vm.get_slot_count();
    if slot >= count {
        return foreign_error(format!("slot {slot} is out of range ({count} slots)"));
    }
    // SAFETY: the slot exists.
    if unsafe { ffi::shimSlotIsMapKey(vm.raw_vm(), c_slot(slot)) } {
        Ok(())
    } else {
        foreign_error(format!("the value in slot {slot} cannot be a key in a map"))
    }
}

/// The slot API: how foreign methods and the host exchange values with Wren.
///
/// Slots are numbered from 0. In a foreign method slot 0 holds the receiver and
/// is where the return value goes, and slots 1 and up hold the arguments.
///
/// Reading a slot that does not exist or holds another type is an error.
/// Writing to a slot that does not exist yet creates it.
pub trait WrenSlotApi: RawVm {
    /// Number of slots available (receiver + arguments).
    fn get_slot_count(&self) -> usize {
        // SAFETY: `raw_vm` is live for the whole call, here and below.
        unsafe { ffi::wrenGetSlotCount(self.raw_vm()) as usize }
    }

    /// Ensure at least `count` slots are available. New ones hold null.
    ///
    /// Panics if `count` is more than 16 million. So do the methods that write
    /// to a slot.
    fn ensure_slots(&self, count: usize) {
        unsafe { ffi::wrenEnsureSlots(self.raw_vm(), c_slot(count)) };
    }

    // ── Type checks ────────────────────────────────────────────────
    /// The type of the value in `slot`, or `Unknown` if there is no such slot.
    fn get_slot_type(&self, slot: usize) -> WrenType {
        if slot >= self.get_slot_count() {
            return WrenType::Unknown;
        }
        match unsafe { ffi::wrenGetSlotType(self.raw_vm(), c_slot(slot)) } {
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

    /// Check whether `slot` contains null.
    fn is_slot_null(&self, slot: usize) -> bool {
        self.get_slot_type(slot) == WrenType::Null
    }

    /// Fail unless `slot` exists and holds a value of type `expected`.
    fn expect_slot_type(&self, slot: usize, expected: WrenType) -> WrenResult<()> {
        let count = self.get_slot_count();
        if slot >= count {
            return foreign_error(format!("slot {slot} is out of range ({count} slots)"));
        }
        let found = self.get_slot_type(slot);
        if found != expected {
            return foreign_error(format!(
                "expected {} in slot {slot}, found {}",
                expected.describe(),
                found.describe()
            ));
        }
        Ok(())
    }

    // ── Typed getters ──────────────────────────────────────────────
    /// Read a boolean from `slot`.
    fn get_slot_bool(&self, slot: usize) -> WrenResult<bool> {
        self.expect_slot_type(slot, WrenType::Bool)?;
        Ok(unsafe { ffi::wrenGetSlotBool(self.raw_vm(), c_slot(slot)) })
    }

    /// Read a number (f64) from `slot`.
    fn get_slot_double(&self, slot: usize) -> WrenResult<f64> {
        self.expect_slot_type(slot, WrenType::Num)?;
        Ok(unsafe { ffi::wrenGetSlotDouble(self.raw_vm(), c_slot(slot)) })
    }

    /// Read a string from `slot`. Wren strings can hold any bytes, so this
    /// fails for one that is not UTF-8. Use
    /// [`get_slot_bytes`](WrenSlotApi::get_slot_bytes) to accept those too.
    fn get_slot_string(&self, slot: usize) -> WrenResult<String> {
        String::from_utf8(self.get_slot_bytes(slot)?).map_err(|_| {
            WrenError::Foreign(format!("the string in slot {slot} is not valid UTF-8"))
        })
    }

    /// Read the raw bytes of the string in `slot`.
    fn get_slot_bytes(&self, slot: usize) -> WrenResult<Vec<u8>> {
        self.expect_slot_type(slot, WrenType::String)?;
        let mut length: c_int = 0;
        // SAFETY: the slot holds a string, and it is copied before anything
        // else can run and collect it.
        unsafe {
            let bytes = ffi::wrenGetSlotBytes(self.raw_vm(), c_slot(slot), &raw mut length);
            Ok(std::slice::from_raw_parts(bytes.cast::<u8>(), length as usize).to_vec())
        }
    }

    // ── List operations ────────────────────────────────────────────
    /// Number of elements in the list stored in `slot`.
    fn get_list_count(&self, slot: usize) -> WrenResult<usize> {
        self.expect_slot_type(slot, WrenType::List)?;
        Ok(unsafe { ffi::wrenGetListCount(self.raw_vm(), c_slot(slot)) as usize })
    }

    /// Copy the element at `index` of the list in `list_slot` into `elem_slot`.
    fn get_list_element(&self, list_slot: usize, index: usize, elem_slot: usize) -> WrenResult<()> {
        let count = self.get_list_count(list_slot)?;
        if index >= count {
            return foreign_error(format!("index {index} is out of range ({count} elements)"));
        }
        self.ensure_slots(elem_slot + 1);
        unsafe {
            ffi::wrenGetListElement(
                self.raw_vm(),
                c_slot(list_slot),
                index as c_int,
                c_slot(elem_slot),
            );
        }
        Ok(())
    }

    /// Create an empty list in `slot`.
    fn set_slot_new_list(&self, slot: usize) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotNewList(self.raw_vm(), c_slot(slot)) };
    }

    /// Replace the element at `index` of the list in `list_slot` with the value
    /// in `elem_slot`.
    fn set_list_element(&self, list_slot: usize, index: usize, elem_slot: usize) -> WrenResult<()> {
        let count = self.get_list_count(list_slot)?;
        if index >= count {
            return foreign_error(format!("index {index} is out of range ({count} elements)"));
        }
        self.ensure_slots(elem_slot + 1);
        unsafe {
            ffi::wrenSetListElement(
                self.raw_vm(),
                c_slot(list_slot),
                index as c_int,
                c_slot(elem_slot),
            );
        }
        Ok(())
    }

    /// Insert the value in `elem_slot` into the list in `list_slot`, before the
    /// element at `index`. If `index` is the length of the list, this appends.
    fn insert_in_list(&self, list_slot: usize, index: usize, elem_slot: usize) -> WrenResult<()> {
        let count = self.get_list_count(list_slot)?;
        if index > count {
            return foreign_error(format!("index {index} is out of range ({count} elements)"));
        }
        self.ensure_slots(elem_slot + 1);
        unsafe {
            ffi::wrenInsertInList(
                self.raw_vm(),
                c_slot(list_slot),
                index as c_int,
                c_slot(elem_slot),
            );
        }
        Ok(())
    }

    // ── Map operations ─────────────────────────────────────────────
    //
    // Keys can be null, booleans, numbers, strings, ranges and classes.

    /// Create an empty map in `slot`.
    fn set_slot_new_map(&self, slot: usize) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotNewMap(self.raw_vm(), c_slot(slot)) };
    }

    /// Number of entries in the map stored in `slot`.
    fn get_map_count(&self, slot: usize) -> WrenResult<usize> {
        self.expect_slot_type(slot, WrenType::Map)?;
        Ok(unsafe { ffi::wrenGetMapCount(self.raw_vm(), c_slot(slot)) as usize })
    }

    /// Whether the map in `map_slot` has the key in `key_slot`.
    fn map_contains_key(&self, map_slot: usize, key_slot: usize) -> WrenResult<bool> {
        self.expect_slot_type(map_slot, WrenType::Map)?;
        expect_map_key(self, key_slot)?;
        Ok(
            unsafe {
                ffi::wrenGetMapContainsKey(self.raw_vm(), c_slot(map_slot), c_slot(key_slot))
            },
        )
    }

    /// Copy the value for the key in `key_slot` of the map in `map_slot` into
    /// `value_slot`, or null if the map does not have that key.
    fn get_map_value(&self, map_slot: usize, key_slot: usize, value_slot: usize) -> WrenResult<()> {
        self.expect_slot_type(map_slot, WrenType::Map)?;
        expect_map_key(self, key_slot)?;
        self.ensure_slots(value_slot + 1);
        unsafe {
            ffi::wrenGetMapValue(
                self.raw_vm(),
                c_slot(map_slot),
                c_slot(key_slot),
                c_slot(value_slot),
            );
        }
        Ok(())
    }

    /// Set the value for the key in `key_slot` of the map in `map_slot` to the
    /// value in `value_slot`.
    fn set_map_value(&self, map_slot: usize, key_slot: usize, value_slot: usize) -> WrenResult<()> {
        self.expect_slot_type(map_slot, WrenType::Map)?;
        expect_map_key(self, key_slot)?;
        self.ensure_slots(value_slot + 1);
        unsafe {
            ffi::wrenSetMapValue(
                self.raw_vm(),
                c_slot(map_slot),
                c_slot(key_slot),
                c_slot(value_slot),
            );
        }
        Ok(())
    }

    /// Remove the key in `key_slot` from the map in `map_slot`. Its value, or
    /// null if there was none, is stored in `removed_slot`.
    fn remove_map_value(
        &self,
        map_slot: usize,
        key_slot: usize,
        removed_slot: usize,
    ) -> WrenResult<()> {
        self.expect_slot_type(map_slot, WrenType::Map)?;
        expect_map_key(self, key_slot)?;
        self.ensure_slots(removed_slot + 1);
        unsafe {
            ffi::wrenRemoveMapValue(
                self.raw_vm(),
                c_slot(map_slot),
                c_slot(key_slot),
                c_slot(removed_slot),
            );
        }
        Ok(())
    }

    // ── Typed setters ──────────────────────────────────────────────
    /// Store a boolean in `slot`.
    fn set_slot_bool(&self, slot: usize, value: bool) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotBool(self.raw_vm(), c_slot(slot), value) };
    }

    /// Store a number (f64) in `slot`.
    fn set_slot_double(&self, slot: usize, value: f64) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotDouble(self.raw_vm(), c_slot(slot), value) };
    }

    /// Store null in `slot`.
    fn set_slot_null(&self, slot: usize) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotNull(self.raw_vm(), c_slot(slot)) };
    }

    /// Store a string in `slot`.
    fn set_slot_string(&self, slot: usize, value: &str) {
        self.set_slot_bytes(slot, value.as_bytes());
    }

    /// Store a string made of arbitrary bytes in `slot`.
    fn set_slot_bytes(&self, slot: usize, value: &[u8]) {
        self.ensure_slots(slot + 1);
        unsafe {
            ffi::wrenSetSlotBytes(
                self.raw_vm(),
                c_slot(slot),
                value.as_ptr().cast(),
                value.len(),
            );
        }
    }

    // ── Raw foreign objects ────────────────────────────────────────
    /// Allocate a new foreign object in `slot`, using the class in
    /// `class_slot`, with `size` bytes of raw storage. Prefer [`new_foreign`],
    /// which stores a Rust value and remembers its type.
    ///
    /// The storage is aligned to 8 bytes and is not initialized.
    ///
    /// # Safety
    /// `slot` must exist, and `class_slot` must hold a foreign class whose
    /// finalizer accepts what the caller writes to the returned pointer.
    unsafe fn set_slot_new_foreign(&self, slot: usize, class_slot: usize, size: usize) -> *mut u8 {
        unsafe {
            ffi::wrenSetSlotNewForeign(self.raw_vm(), c_slot(slot), c_slot(class_slot), size).cast()
        }
    }

    /// Get a pointer to the raw data of the foreign object in `slot`. Prefer
    /// [`foreign_ptr`], which checks the type.
    ///
    /// # Safety
    /// `slot` must hold a foreign object. The pointer is valid for as long as
    /// that object is reachable.
    unsafe fn get_slot_foreign(&self, slot: usize) -> *mut u8 {
        unsafe { ffi::wrenGetSlotForeign(self.raw_vm(), c_slot(slot)).cast() }
    }

    // ── Variable / class loading ───────────────────────────────────
    /// Whether the module has been loaded.
    fn has_module(&self, module: &str) -> bool {
        c_string(module)
            .is_ok_and(|module| unsafe { ffi::wrenHasModule(self.raw_vm(), module.as_ptr()) })
    }

    /// Whether the module has been loaded and has a top-level variable `name`.
    fn has_variable(&self, module: &str, name: &str) -> bool {
        let (Ok(c_module), Ok(c_name)) = (c_string(module), c_string(name)) else {
            return false;
        };
        // SAFETY: the C function requires the module to exist.
        self.has_module(module)
            && unsafe { ffi::wrenHasVariable(self.raw_vm(), c_module.as_ptr(), c_name.as_ptr()) }
    }

    /// Load the value of a top-level variable into `slot`.
    fn get_variable(&self, module: &str, name: &str, slot: usize) -> WrenResult<()> {
        let c_module = c_string(module)?;
        let c_name = c_string(name)?;
        self.ensure_slots(slot + 1);
        // SAFETY: the C functions require the module, then the variable, to exist.
        unsafe {
            if !self.has_module(module) {
                return foreign_error(format!("there is no module '{module}'"));
            }
            if !self.has_variable(module, name) {
                return foreign_error(format!("there is no variable '{name}' in '{module}'"));
            }
            ffi::wrenGetVariable(
                self.raw_vm(),
                c_module.as_ptr(),
                c_name.as_ptr(),
                c_slot(slot),
            );
        }
        Ok(())
    }

    // ── Fiber control ──────────────────────────────────────────────
    /// Abort the current fiber with the error value in `slot`.
    fn abort_fiber(&self, slot: usize) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenAbortFiber(self.raw_vm(), c_slot(slot)) };
    }

    // ── Handles (keeping values, invoking methods and `Fn`s) ───────
    //
    // A handle keeps a Wren value alive outside the VM. The usual pattern for
    // callbacks is to capture an `Fn` in a foreign method, return, and invoke
    // it later from the host loop.

    /// Create a reusable call handle for the method `signature`
    /// (e.g. `"call()"`, `"call(_)"`, `"someMethod(_,_)"`).
    ///
    /// Release it with [`release_handle`](WrenSlotApi::release_handle). Returns
    /// null if `signature` is empty, contains a NUL byte or has more than 16
    /// parameters.
    fn make_call_handle(&self, signature: &str) -> *mut ffi::WrenHandle {
        match CString::new(signature) {
            Ok(text) if !signature.is_empty() && parameter_count(signature) <= 16 => unsafe {
                ffi::wrenMakeCallHandle(self.raw_vm(), text.as_ptr())
            },
            _ => std::ptr::null_mut(),
        }
    }

    /// Invoke a call handle created by [`make_call_handle`](WrenSlotApi::make_call_handle).
    ///
    /// Put the receiver in slot 0 and the arguments in the slots after it
    /// first. On success the return value is left in slot 0.
    ///
    /// This only works from the host. Calling it inside a foreign method is an
    /// error, because the interpreter is already running.
    ///
    /// # Safety
    /// `method` must be null or a handle from this VM that has not been released.
    unsafe fn call(&self, method: *mut ffi::WrenHandle) -> WrenResult<()> {
        if method.is_null() {
            return foreign_error("cannot call a null handle".to_string());
        }
        let vm = self.raw_vm();
        let needed = match unsafe { ffi::shimCallSlots(vm, method) } {
            ffi::SHIM_CALL_NO_SLOTS => {
                return foreign_error("no receiver has been stored in slot 0".to_string())
            }
            ffi::SHIM_CALL_REENTRANT => {
                return foreign_error("cannot call into Wren from a foreign method".to_string())
            }
            ffi::SHIM_CALL_NOT_A_METHOD => {
                return foreign_error("the handle is not a call handle".to_string())
            }
            slots => slots as usize,
        };
        let count = self.get_slot_count();
        if count < needed {
            return foreign_error(format!(
                "the call needs {needed} slots, but {count} are set"
            ));
        }
        unsafe {
            let result = ffi::wrenCall(vm, method);
            crate::vm::finish_run(vm, result)
        }
    }

    /// Keep the value in `slot` alive with a handle. Returns null if there is
    /// no such slot. Release it with [`release_handle`](WrenSlotApi::release_handle).
    fn get_slot_handle(&self, slot: usize) -> *mut ffi::WrenHandle {
        if slot >= self.get_slot_count() {
            return std::ptr::null_mut();
        }
        unsafe { ffi::wrenGetSlotHandle(self.raw_vm(), c_slot(slot)) }
    }

    /// Store the value a handle refers to in `slot`.
    ///
    /// # Safety
    /// `handle` must be a handle from this VM that has not been released.
    unsafe fn set_slot_handle(&self, slot: usize, handle: *mut ffi::WrenHandle) {
        self.ensure_slots(slot + 1);
        unsafe { ffi::wrenSetSlotHandle(self.raw_vm(), c_slot(slot), handle) };
    }

    /// Release a handle, allowing its value to be collected.
    ///
    /// # Safety
    /// `handle` must be null or a handle from this VM that has not been released.
    unsafe fn release_handle(&self, handle: *mut ffi::WrenHandle) {
        if !handle.is_null() {
            unsafe { ffi::wrenReleaseHandle(self.raw_vm(), handle) };
        }
    }
}

/// How `#[derive(WrenForeign)]` creates objects of a type that has no method
/// marked `#[wren(constructor)]`.
///
/// `#[wren_methods]` defines inherent items with the same names for a
/// constructor, and Rust prefers those over the ones from a trait.
#[doc(hidden)]
pub trait DefaultConstructor: Default {
    const __WREN_CONSTRUCTOR: &'static str = "new()";

    fn __wren_construct(_vm: &dyn WrenSlotApi) -> WrenResult<Self> {
        Ok(Self::default())
    }
}

impl<T: Default> DefaultConstructor for T {}

// ── Typed foreign objects ──────────────────────────────────────────────

/// Start of the data of every object made by [`new_foreign`]. The value follows
/// it, at the next address that suits its alignment.
#[repr(C)]
struct ForeignHeader {
    /// Must come first: this is the C side's `ShimForeignHeader`.
    drop: unsafe extern "C" fn(*mut c_void),
    type_id: TypeId,
}

/// Where the value lives in an object whose data starts at `data`.
fn value_ptr<T>(data: *mut u8) -> *mut T {
    let start = data.wrapping_add(size_of::<ForeignHeader>());
    start
        .wrapping_add(start.align_offset(align_of::<T>()))
        .cast()
}

/// Finalizer for an object holding a `T`.
unsafe extern "C" fn drop_value<T>(data: *mut c_void) {
    let value = value_ptr::<T>(data.cast());
    // A destructor must not unwind into the C garbage collector.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        std::ptr::drop_in_place(value);
    }));
    if result.is_err() {
        log::error!("dropping a {} panicked", std::any::type_name::<T>());
    }
}

/// Create a foreign object holding `value` in `slot`, using the class in
/// `class_slot`. The value is dropped when the object is garbage collected.
///
/// Fails if `class_slot` does not hold a class that was registered with
/// [`ForeignClassRegistry::register_type`].
pub fn new_foreign<T: WrenForeign>(
    vm: &dyn WrenSlotApi,
    slot: usize,
    class_slot: usize,
    value: T,
) -> WrenResult<()> {
    vm.ensure_slots(slot.max(class_slot) + 1);
    if !unsafe { ffi::shimSlotIsTypedClass(vm.raw_vm(), c_slot(class_slot)) } {
        return foreign_error(format!(
            "{} is not bound to a foreign class",
            T::class_name()
        ));
    }
    let size = size_of::<ForeignHeader>() + align_of::<T>() + size_of::<T>();
    let header = ForeignHeader {
        drop: drop_value::<T>,
        type_id: TypeId::of::<T>(),
    };
    // SAFETY: the class uses the typed finalizer, and header and value are both
    // written before anything can trigger a collection. `size` leaves room for
    // the value wherever `value_ptr` places it.
    unsafe {
        let data = vm.set_slot_new_foreign(slot, class_slot, size);
        data.cast::<ForeignHeader>().write_unaligned(header);
        value_ptr::<T>(data).write(value);
    }
    Ok(())
}

/// Get a pointer to the `T` held by the foreign object in `slot`.
///
/// Fails unless the slot holds an object made by [`new_foreign`] with this very
/// type. The pointer is valid for as long as that object is reachable, which
/// for the receiver and arguments of a foreign method is the whole call.
pub fn foreign_ptr<T: WrenForeign>(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<*mut T> {
    if slot < vm.get_slot_count() {
        // SAFETY: a non-null result points at a header written by `new_foreign`.
        unsafe {
            let data: *mut u8 = ffi::shimSlotTypedForeign(vm.raw_vm(), c_slot(slot)).cast();
            if !data.is_null()
                && data.cast::<ForeignHeader>().read_unaligned().type_id == TypeId::of::<T>()
            {
                return Ok(value_ptr(data));
            }
        }
    }
    foreign_error(format!("expected a {} in slot {slot}", T::class_name()))
}

/// Trait for types that can be used as foreign classes in Wren
///
/// Implement this trait to allow a Rust type to be allocated and managed by Wren.
/// Use `#[derive(WrenForeign)]` for automatic implementation.
pub trait WrenForeign: Sized + 'static {
    /// Allocate a new instance from Wren
    ///
    /// This is called when the foreign class constructor is invoked.
    /// Arguments are accessed via the slot API starting at slot 1.
    fn allocate(vm: &dyn WrenSlotApi) -> WrenResult<Self>;

    /// The Wren class name for this type.
    ///
    /// Used by the blanket `ToSlot`/`FromSlot` implementations to load the
    /// class into a scratch slot before calling `set_slot_new_foreign`.
    /// `#[derive(WrenForeign)]` generates this automatically from the struct name.
    fn class_name() -> &'static str;

    /// The Wren module this class is declared in.
    ///
    /// Defaults to `"main"`. Override if your class lives in a different module.
    fn module_name() -> &'static str {
        "main"
    }

    /// The Wren constructor signature for code generation via `to_wren()`.
    ///
    /// Defaults to `"new()"`. Override when your allocator reads arguments
    /// from slots 1+, e.g. return `"new(x, y)"` for a two-argument constructor.
    fn constructor_signature() -> &'static str {
        "new()"
    }
}

/// Trait for converting Rust values to Wren slot values
pub trait ToSlot {
    /// Write this value to a slot
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()>;
}

/// Trait for converting Wren slot values to Rust types
pub trait FromSlot: Sized {
    /// Read a value from a slot
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self>;
}

// Implement ToSlot/FromSlot for primitive types

impl ToSlot for f64 {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        vm.set_slot_double(slot, *self);
        Ok(())
    }
}

impl FromSlot for f64 {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        vm.get_slot_double(slot)
    }
}

impl ToSlot for bool {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        vm.set_slot_bool(slot, *self);
        Ok(())
    }
}

impl FromSlot for bool {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        vm.get_slot_bool(slot)
    }
}

impl ToSlot for String {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        vm.set_slot_string(slot, self);
        Ok(())
    }
}

impl FromSlot for String {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        vm.get_slot_string(slot)
    }
}

impl ToSlot for &str {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        vm.set_slot_string(slot, self);
        Ok(())
    }
}

impl ToSlot for () {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        vm.set_slot_null(slot);
        Ok(())
    }
}

impl<T: ToSlot> ToSlot for Option<T> {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        match self {
            Some(val) => val.to_slot(vm, slot),
            None => {
                vm.set_slot_null(slot);
                Ok(())
            }
        }
    }
}

impl<T: FromSlot> FromSlot for Option<T> {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        if vm.is_slot_null(slot) {
            Ok(None)
        } else {
            Ok(Some(T::from_slot(vm, slot)?))
        }
    }
}

// ── Blanket ToSlot / FromSlot for WrenForeign types ───────────────────
//
// Any `T: WrenForeign + Clone` automatically gains `ToSlot` and `FromSlot`.
//
// Writing:  loads the class by name into a scratch slot (slot+1) and creates an
//           object holding a clone of the value.
//
// Reading:  checks the type of the object and clones the value out.
//
// These impls are coherent because primitive types (`f64`, `bool`,
// `String`, ...) cannot implement `WrenForeign` from outside `wren-core`
// (orphan rule), so there is no overlap with the hand-written impls above.

impl<T: WrenForeign + Clone> ToSlot for T {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        let class_slot = slot + 1;
        vm.get_variable(T::module_name(), T::class_name(), class_slot)?;
        new_foreign(vm, slot, class_slot, self.clone())
    }
}

impl<T: WrenForeign + Clone> FromSlot for T {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        let value = foreign_ptr::<T>(vm, slot)?;
        // SAFETY: `foreign_ptr` checked the type, and the object is in a slot.
        Ok(unsafe { (*value).clone() })
    }
}

/// Type-safe wrapper around a slot index
///
/// Provides compile-time type checking for slot operations.
pub struct TypedSlot<'a, T> {
    vm: &'a dyn WrenSlotApi,
    slot: usize,
    _phantom: core::marker::PhantomData<T>,
}

impl<'a, T> TypedSlot<'a, T> {
    /// Create a new typed slot reference
    pub fn new(vm: &'a dyn WrenSlotApi, slot: usize) -> Self {
        Self {
            vm,
            slot,
            _phantom: core::marker::PhantomData,
        }
    }

    /// Get the slot index
    pub fn index(&self) -> usize {
        self.slot
    }
}

impl<T: FromSlot> TypedSlot<'_, T> {
    /// Read the value from this slot
    pub fn get(&self) -> WrenResult<T> {
        T::from_slot(self.vm, self.slot)
    }
}

impl<T: ToSlot> TypedSlot<'_, T> {
    /// Write a value to this slot
    pub fn set(&self, value: T) -> WrenResult<()> {
        value.to_slot(self.vm, self.slot)
    }
}

/// Registry for foreign methods
///
/// Collects method bindings and provides lookup for the bind_foreign_method callback.
pub struct ForeignMethodRegistry {
    methods: HashMap<(String, String, bool, String), ForeignMethodFn>,
}

impl ForeignMethodRegistry {
    /// Create a new empty registry
    pub fn new() -> Self {
        Self {
            methods: HashMap::new(),
        }
    }

    /// Register a foreign method
    ///
    /// # Arguments
    /// * `module` - Module name (e.g. "main")
    /// * `class` - Class name (e.g. "Counter")
    /// * `is_static` - Whether this is a static method
    /// * `signature` - Method signature (e.g. "increment(_)")
    /// * `func` - The Rust function to call
    pub fn register(
        &mut self,
        module: impl Into<String>,
        class: impl Into<String>,
        is_static: bool,
        signature: impl Into<String>,
        func: ForeignMethodFn,
    ) {
        let key = (module.into(), class.into(), is_static, signature.into());
        self.methods.insert(key, func);
    }

    /// Bind a foreign method (for use in bind_foreign_method_fn callback)
    pub fn bind(
        &self,
        module: &str,
        class: &str,
        is_static: bool,
        signature: &str,
    ) -> Option<ForeignMethodFn> {
        let key = (
            module.to_string(),
            class.to_string(),
            is_static,
            signature.to_string(),
        );
        self.methods.get(&key).cloned()
    }
}

impl Default for ForeignMethodRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Registry for foreign classes
///
/// Collects class bindings (allocators and finalizers) and provides lookup
/// for the bind_foreign_class callback.
pub struct ForeignClassRegistry {
    classes: HashMap<(String, String), ForeignClassMethods>,
}

impl ForeignClassRegistry {
    /// Create a new empty registry
    pub fn new() -> Self {
        Self {
            classes: HashMap::new(),
        }
    }

    /// Register a foreign class
    ///
    /// # Arguments
    /// * `module` - Module name (e.g. "main")
    /// * `class` - Class name (e.g. "Counter")
    /// * `allocate` - The allocator function
    /// * `finalize` - Optional finalizer function
    pub fn register(
        &mut self,
        module: impl Into<String>,
        class: impl Into<String>,
        allocate: ForeignMethodFn,
        finalize: Option<FinalizerFn>,
    ) {
        let finalize = finalize.map_or(Finalizer::None, Finalizer::Raw);
        self.classes.insert(
            (module.into(), class.into()),
            ForeignClassMethods { allocate, finalize },
        );
    }

    /// Register a foreign class whose objects each hold a `T`.
    ///
    /// Objects are created with [`WrenForeign::allocate`] and dropped when they
    /// are garbage collected.
    pub fn register_type<T: WrenForeign>(
        &mut self,
        module: impl Into<String>,
        class: impl Into<String>,
    ) {
        fn allocate<T: WrenForeign>(vm: &dyn WrenSlotApi) -> WrenResult<()> {
            // Slot 0 holds the class, and then the new object.
            new_foreign(vm, 0, 0, T::allocate(vm)?)
        }
        self.classes.insert(
            (module.into(), class.into()),
            ForeignClassMethods {
                allocate: ForeignMethodFn::Plain(allocate::<T>),
                finalize: Finalizer::DropValue,
            },
        );
    }

    /// Bind a foreign class (for use in bind_foreign_class_fn callback)
    pub fn bind(&self, module: &str, class: &str) -> Option<ForeignClassMethods> {
        let key = (module.to_string(), class.to_string());
        self.classes.get(&key).map(|methods| ForeignClassMethods {
            allocate: methods.allocate.clone(),
            finalize: methods.finalize.clone(),
        })
    }
}

impl Default for ForeignClassRegistry {
    fn default() -> Self {
        Self::new()
    }
}
