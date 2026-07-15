//! Rust-idiomatic Foreign Function Interface
//!
//! This module provides traits and helpers for ergonomic FFI with Wren.
//! Use these instead of the low-level slot API for type-safe, idiomatic Rust code.

use crate::error::WrenResult;
use crate::objects::{FinalizerFn, ForeignMethodFn};
use crate::vm::ffi;
use hashbrown::HashMap;

// ── Shared types (formerly in vm/config.rs) ────────────────────────────

/// Foreign class methods (allocator and optional finalizer)
///
/// Returned by the bind_foreign_class callback
pub struct ForeignClassMethods {
    /// Allocator function (required)
    /// Called when a foreign object is constructed via `new()`
    /// Should allocate and initialize the foreign data
    pub allocate: ForeignMethodFn,

    /// Finalizer function (optional)
    /// Called when the foreign object is garbage collected
    /// Should clean up any resources held by the foreign data
    pub finalize: Option<FinalizerFn>,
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

// ── Slot API trait ─────────────────────────────────────────────────────

/// Backend-agnostic slot API for Wren foreign methods.
///
/// `CWrenVm` (C backend) implements this trait, providing foreign
/// methods with a uniform slot-based API for accessing arguments
/// and returning values.
pub trait WrenSlotApi {
    /// Number of slots available (receiver + arguments).
    fn get_slot_count(&self) -> usize;
    /// Ensure at least `count` slots are available.
    fn ensure_slots(&self, count: usize);

    // ── Typed getters ──────────────────────────────────────────────
    /// Read a boolean from `slot`.
    fn get_slot_bool(&self, slot: usize) -> WrenResult<bool>;
    /// Read a number (f64) from `slot`.
    fn get_slot_double(&self, slot: usize) -> WrenResult<f64>;
    /// Read a string from `slot`.
    fn get_slot_string(&self, slot: usize) -> WrenResult<String>;

    // ── List operations ────────────────────────────────────────────
    /// Number of elements in the list stored in `slot`.
    fn get_list_count(&self, slot: usize) -> usize;
    /// Copy the element at `index` of the list in `list_slot` into `elem_slot`.
    fn get_list_element(&self, list_slot: usize, index: usize, elem_slot: usize);

    // ── Typed setters ──────────────────────────────────────────────
    /// Store a boolean in `slot`.
    fn set_slot_bool(&self, slot: usize, value: bool);
    /// Store a number (f64) in `slot`.
    fn set_slot_double(&self, slot: usize, value: f64);
    /// Store null in `slot`.
    fn set_slot_null(&self, slot: usize);
    /// Store a string in `slot`.
    fn set_slot_string(&self, slot: usize, value: &str);

    // ── Type checks ────────────────────────────────────────────────
    /// Get the type of the value in `slot`.
    fn get_slot_type(&self, slot: usize) -> WrenType;

    /// Check whether `slot` contains null.
    fn is_slot_null(&self, slot: usize) -> bool {
        self.get_slot_type(slot) == WrenType::Null
    }

    // ── Foreign object operations ──────────────────────────────────
    /// Allocate a new foreign object in `slot`, using the class in
    /// `class_slot`, with `size` bytes of raw storage.  Returns a
    /// pointer to the foreign data.
    ///
    /// # Safety
    /// `slot` and `class_slot` must be valid; the returned pointer is
    /// only valid during the current foreign method call.
    unsafe fn set_slot_new_foreign(&self, slot: usize, class_slot: usize, size: usize) -> *mut u8;

    /// Get a pointer to the foreign data in `slot`.
    ///
    /// # Safety
    /// `slot` must contain a foreign instance.
    unsafe fn get_slot_foreign(&self, slot: usize) -> *mut u8;

    // ── Variable / class loading ───────────────────────────────────
    /// Load the value of a top-level variable into `slot`.
    ///
    /// This is required when you need to write a new foreign object into a
    /// slot (via `set_slot_new_foreign`), which needs the class itself loaded
    /// into a scratch slot first.
    fn get_variable(&self, module: &str, name: &str, slot: usize);

    // ── Fiber control ──────────────────────────────────────────────
    /// Abort the current fiber with the error value in `slot`.
    fn abort_fiber(&self, slot: usize);

    // ── Call handles (invoking wren methods / `Fn`s) ───────────────
    //
    // These mirror `wren-sys`'s `Vm` handle API and let native code store a
    // wren `Fn` (or any object) as a GC-protected handle and invoke it later
    // — the pattern deluge needs for Metro timers and Midi/pad callbacks.

    /// Create a reusable call handle for the method `signature`
    /// (e.g. `"call()"`, `"call(_)"`, `"someMethod(_,_)"`).
    ///
    /// The handle keeps the method symbol alive and can be reused across many
    /// [`call`](WrenSlotApi::call) invocations. Release it with
    /// [`release_handle`](WrenSlotApi::release_handle) when done. Returns a
    /// null pointer on failure.
    fn make_call_handle(&self, signature: &str) -> *mut ffi::WrenHandle;

    /// Invoke a call handle created by [`make_call_handle`](WrenSlotApi::make_call_handle).
    ///
    /// Set up the receiver in slot 0 and any arguments in slots `1..` first
    /// (e.g. via [`ensure_slots`](WrenSlotApi::ensure_slots) +
    /// [`set_slot_handle`](WrenSlotApi::set_slot_handle) / the typed setters).
    /// On success the return value is left in slot 0.
    ///
    /// # Reentrancy — must be called from host (top-level) context
    /// The underlying C `wrenCall` drives the interpreter on the VM's
    /// top-level API stub fiber: it requires `vm->fiber->numFrames == 0` and
    /// resets the fiber's stack top to the callee's frame. It is therefore
    /// **only** safe to call once control has returned to the host — i.e.
    /// *not* from inside a foreign method (which runs with frames on the
    /// stack). Calling it reentrantly from a foreign method would clobber the
    /// running fiber and corrupt the VM. The supported pattern is: capture the
    /// `Fn` during the foreign method with
    /// [`get_slot_handle`](WrenSlotApi::get_slot_handle), return, then invoke
    /// it later from the host loop.
    fn call(&self, method: *mut ffi::WrenHandle) -> WrenResult<()>;

    /// Read the object in `slot` as a GC-protected handle.
    ///
    /// Use this to capture a wren `Fn` (or any value) passed into a foreign
    /// method so it can be invoked after the call returns. Release it with
    /// [`release_handle`](WrenSlotApi::release_handle).
    fn get_slot_handle(&self, slot: usize) -> *mut ffi::WrenHandle;

    /// Store a previously obtained handle into `slot`.
    fn set_slot_handle(&self, slot: usize, handle: *mut ffi::WrenHandle);

    /// Release a handle obtained from
    /// [`make_call_handle`](WrenSlotApi::make_call_handle) or
    /// [`get_slot_handle`](WrenSlotApi::get_slot_handle), allowing the
    /// referenced object to be garbage collected. Null handles are ignored.
    fn release_handle(&self, handle: *mut ffi::WrenHandle);

    // ── Downcast support ───────────────────────────────────────────
    /// Downcast to a concrete VM type.
    ///
    /// Used internally by built-in modules that need backend-specific
    /// APIs beyond the slot interface.
    #[doc(hidden)]
    fn as_any(&self) -> &dyn core::any::Any;
}

/// Trait for types that can be used as foreign classes in Wren
///
/// Implement this trait to allow a Rust type to be allocated and managed by Wren.
/// Use `#[derive(WrenForeign)]` or `#[wren_class]` for automatic implementation.
pub trait WrenForeign: Sized {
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

    /// Size of the type in bytes (for GC accounting)
    fn size_of() -> usize {
        size_of::<Self>()
    }

    /// Optional finalizer called when the object is garbage collected
    ///
    /// The default implementation does nothing. Override if your type
    /// holds resources that need explicit cleanup.
    fn finalize(_data: *mut Self) {
        // Default: no-op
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
// Writing:  ensures a scratch slot at (slot+1), loads the class by name into
//           it, then allocates a new foreign with `set_slot_new_foreign` and
//           copy-constructs via `ptr::write`.
//
// Reading:  reads the raw pointer with `get_slot_foreign` and clones the
//           value out.
//
// Safety note: these impls are coherent because primitive types (`f64`, `bool`,
// `String`, ...) cannot implement `WrenForeign` from outside `wren-core`
// (orphan rule), so there is no overlap with the hand-written impls above.

impl<T: WrenForeign + Clone> ToSlot for T {
    fn to_slot(&self, vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<()> {
        // We need a scratch slot for the class object.
        // Use the slot immediately after the target slot.
        let class_slot = slot + 1;
        vm.ensure_slots(class_slot + 1);
        vm.get_variable(T::module_name(), T::class_name(), class_slot);
        let data = unsafe { vm.set_slot_new_foreign(slot, class_slot, size_of::<T>()) };
        if data.is_null() {
            return Err(crate::error::WrenError::Foreign(format!(
                "set_slot_new_foreign returned null for {}",
                T::class_name()
            )));
        }
        unsafe { std::ptr::write(data as *mut T, self.clone()) };
        Ok(())
    }
}

impl<T: WrenForeign + Clone> FromSlot for T {
    fn from_slot(vm: &dyn WrenSlotApi, slot: usize) -> WrenResult<Self> {
        let ptr = unsafe { vm.get_slot_foreign(slot) };
        if ptr.is_null() {
            return Err(crate::error::WrenError::Foreign(format!(
                "expected a {} foreign object in slot {slot}, got null",
                T::class_name()
            )));
        }
        Ok(unsafe { (*(ptr as *const T)).clone() })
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
        let key = (module.into(), class.into());
        self.classes
            .insert(key, ForeignClassMethods { allocate, finalize });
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
