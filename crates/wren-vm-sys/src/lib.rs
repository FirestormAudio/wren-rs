//! Raw bindings to the C VM of Wren, and to the shim that builds functions out of
//! bytecode for it.
//!
//! All safety wrapping happens in `wren-core`.

use std::os::raw::{c_char, c_double, c_int, c_uchar, c_void};

// ── Opaque C types ─────────────────────────────────────────────────────

/// Opaque handle to the C Wren VM.
pub enum WrenVM {}

/// Opaque handle to a C Wren object handle (prevents GC collection).
pub enum WrenHandle {}

/// Opaque handle to a compiled C function object.
pub enum ObjFn {}

/// Opaque handle to a C module object.
pub enum ObjModule {}

/// Opaque handle to a C fiber object.
pub enum ObjFiber {}

// ── C Wren public API result type ──────────────────────────────────────

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrenInterpretResult {
    Success = 0,
    CompileError = 1,
    RuntimeError = 2,
}

// ── C Wren error type ──────────────────────────────────────────────────

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrenErrorType {
    Compile = 0,
    Runtime = 1,
    StackTrace = 2,
}

// ── C Wren type tag (matches WrenType in wren.h) ───────────────────────

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CWrenType {
    Bool = 0,
    Num = 1,
    Foreign = 2,
    List = 3,
    Map = 4,
    Null = 5,
    String = 6,
    Unknown = 7,
}

// ── Callback types ─────────────────────────────────────────────────────

pub type WrenWriteFn = Option<unsafe extern "C" fn(vm: *mut WrenVM, text: *const c_char)>;

pub type WrenErrorFn = Option<
    unsafe extern "C" fn(
        vm: *mut WrenVM,
        error_type: WrenErrorType,
        module: *const c_char,
        line: c_int,
        message: *const c_char,
    ),
>;

pub type WrenForeignMethodFn = Option<unsafe extern "C" fn(vm: *mut WrenVM)>;

pub type WrenFinalizerFn = Option<unsafe extern "C" fn(data: *mut c_void)>;

pub type WrenResolveModuleFn = Option<
    unsafe extern "C" fn(
        vm: *mut WrenVM,
        importer: *const c_char,
        name: *const c_char,
    ) -> *const c_char,
>;

pub type WrenLoadModuleCompleteFn = Option<
    unsafe extern "C" fn(vm: *mut WrenVM, name: *const c_char, result: WrenLoadModuleResult),
>;

#[repr(C)]
pub struct WrenLoadModuleResult {
    pub source: *const c_char,
    pub on_complete: WrenLoadModuleCompleteFn,
    pub user_data: *mut c_void,
}

pub type WrenLoadModuleFn =
    Option<unsafe extern "C" fn(vm: *mut WrenVM, name: *const c_char) -> WrenLoadModuleResult>;

pub type WrenBindForeignMethodFn = Option<
    unsafe extern "C" fn(
        vm: *mut WrenVM,
        module: *const c_char,
        class_name: *const c_char,
        is_static: bool,
        signature: *const c_char,
    ) -> WrenForeignMethodFn,
>;

#[repr(C)]
pub struct WrenForeignClassMethods {
    pub allocate: WrenForeignMethodFn,
    pub finalize: WrenFinalizerFn,
}

pub type WrenBindForeignClassFn = Option<
    unsafe extern "C" fn(
        vm: *mut WrenVM,
        module: *const c_char,
        class_name: *const c_char,
    ) -> WrenForeignClassMethods,
>;

pub type WrenReallocateFn = Option<
    unsafe extern "C" fn(
        memory: *mut c_void,
        new_size: usize,
        user_data: *mut c_void,
    ) -> *mut c_void,
>;

// ── WrenConfiguration ──────────────────────────────────────────────────

#[repr(C)]
pub struct WrenConfiguration {
    pub reallocate_fn: WrenReallocateFn,
    pub resolve_module_fn: WrenResolveModuleFn,
    pub load_module_fn: WrenLoadModuleFn,
    pub bind_foreign_method_fn: WrenBindForeignMethodFn,
    pub bind_foreign_class_fn: WrenBindForeignClassFn,
    pub write_fn: WrenWriteFn,
    pub error_fn: WrenErrorFn,
    pub initial_heap_size: usize,
    pub min_heap_size: usize,
    pub heap_growth_percent: c_int,
    pub user_data: *mut c_void,
}

// ── C Wren public API ──────────────────────────────────────────────────

extern "C" {
    pub fn wrenInitConfiguration(configuration: *mut WrenConfiguration);
    pub fn wrenNewVM(configuration: *mut WrenConfiguration) -> *mut WrenVM;
    pub fn wrenFreeVM(vm: *mut WrenVM);
    pub fn wrenCollectGarbage(vm: *mut WrenVM);

    pub fn wrenInterpret(
        vm: *mut WrenVM,
        module: *const c_char,
        source: *const c_char,
    ) -> WrenInterpretResult;

    pub fn wrenMakeCallHandle(vm: *mut WrenVM, signature: *const c_char) -> *mut WrenHandle;

    pub fn wrenCall(vm: *mut WrenVM, method: *mut WrenHandle) -> WrenInterpretResult;
    pub fn wrenReleaseHandle(vm: *mut WrenVM, handle: *mut WrenHandle);

    // Slot API
    pub fn wrenGetSlotCount(vm: *mut WrenVM) -> c_int;
    pub fn wrenEnsureSlots(vm: *mut WrenVM, num_slots: c_int);
    pub fn wrenGetSlotType(vm: *mut WrenVM, slot: c_int) -> CWrenType;
    pub fn wrenSetSlotNull(vm: *mut WrenVM, slot: c_int);
    pub fn wrenSetSlotBool(vm: *mut WrenVM, slot: c_int, value: bool);
    pub fn wrenSetSlotDouble(vm: *mut WrenVM, slot: c_int, value: c_double);
    pub fn wrenSetSlotString(vm: *mut WrenVM, slot: c_int, text: *const c_char);
    pub fn wrenSetSlotHandle(vm: *mut WrenVM, slot: c_int, handle: *mut WrenHandle);
    pub fn wrenGetSlotDouble(vm: *mut WrenVM, slot: c_int) -> c_double;
    pub fn wrenGetSlotBool(vm: *mut WrenVM, slot: c_int) -> bool;
    pub fn wrenGetSlotString(vm: *mut WrenVM, slot: c_int) -> *const c_char;
    pub fn wrenGetSlotBytes(vm: *mut WrenVM, slot: c_int, length: *mut c_int) -> *const c_char;
    pub fn wrenSetSlotBytes(vm: *mut WrenVM, slot: c_int, bytes: *const c_char, length: usize);
    pub fn wrenGetSlotHandle(vm: *mut WrenVM, slot: c_int) -> *mut WrenHandle;
    pub fn wrenGetSlotForeign(vm: *mut WrenVM, slot: c_int) -> *mut c_void;
    pub fn wrenSetSlotNewForeign(
        vm: *mut WrenVM,
        slot: c_int,
        class_slot: c_int,
        size: usize,
    ) -> *mut c_void;
    pub fn wrenSetSlotNewList(vm: *mut WrenVM, slot: c_int);
    pub fn wrenSetSlotNewMap(vm: *mut WrenVM, slot: c_int);
    pub fn wrenAbortFiber(vm: *mut WrenVM, slot: c_int);

    // List / Map API
    pub fn wrenGetListCount(vm: *mut WrenVM, slot: c_int) -> c_int;
    pub fn wrenGetListElement(vm: *mut WrenVM, list_slot: c_int, index: c_int, element_slot: c_int);
    pub fn wrenSetListElement(vm: *mut WrenVM, list_slot: c_int, index: c_int, element_slot: c_int);
    pub fn wrenInsertInList(vm: *mut WrenVM, list_slot: c_int, index: c_int, element_slot: c_int);

    pub fn wrenGetMapCount(vm: *mut WrenVM, slot: c_int) -> c_int;
    pub fn wrenGetMapContainsKey(vm: *mut WrenVM, map_slot: c_int, key_slot: c_int) -> bool;
    pub fn wrenGetMapValue(vm: *mut WrenVM, map_slot: c_int, key_slot: c_int, value_slot: c_int);
    pub fn wrenSetMapValue(vm: *mut WrenVM, map_slot: c_int, key_slot: c_int, value_slot: c_int);
    pub fn wrenRemoveMapValue(
        vm: *mut WrenVM,
        map_slot: c_int,
        key_slot: c_int,
        removed_value_slot: c_int,
    );

    // Variable API
    pub fn wrenGetVariable(
        vm: *mut WrenVM,
        module: *const c_char,
        name: *const c_char,
        slot: c_int,
    );
    pub fn wrenHasModule(vm: *mut WrenVM, module: *const c_char) -> bool;
    pub fn wrenHasVariable(vm: *mut WrenVM, module: *const c_char, name: *const c_char) -> bool;

    // User data
    pub fn wrenGetUserData(vm: *mut WrenVM) -> *mut c_void;
    pub fn wrenSetUserData(vm: *mut WrenVM, user_data: *mut c_void);
}

// ── Shim API ───────────────────────────────────────────────────────────

extern "C" {
    pub fn shimGetOrCreateModule(vm: *mut WrenVM, name: *const c_char) -> *mut ObjModule;

    pub fn shimNewFunction(
        vm: *mut WrenVM,
        module: *mut ObjModule,
        max_slots: c_int,
        arity: c_int,
        num_upvalues: c_int,
    ) -> *mut ObjFn;

    pub fn shimEmitBytes(vm: *mut WrenVM, func: *mut ObjFn, bytes: *const c_uchar, count: c_int);

    pub fn shimSetFunctionName(
        vm: *mut WrenVM,
        func: *mut ObjFn,
        name: *const c_char,
        length: c_int,
    );

    pub fn shimFillSourceLines(vm: *mut WrenVM, func: *mut ObjFn, line: c_int, count: c_int);

    pub fn shimSetSourceLines(vm: *mut WrenVM, func: *mut ObjFn, lines: *const c_int, count: c_int);

    pub fn shimAddNumConstant(vm: *mut WrenVM, func: *mut ObjFn, value: c_double) -> c_int;

    pub fn shimAddStringConstant(
        vm: *mut WrenVM,
        func: *mut ObjFn,
        text: *const c_char,
        length: c_int,
    ) -> c_int;

    pub fn shimAddNullConstant(vm: *mut WrenVM, func: *mut ObjFn) -> c_int;

    pub fn shimAddBoolConstant(vm: *mut WrenVM, func: *mut ObjFn, is_true: c_int) -> c_int;

    pub fn shimAddFnConstant(vm: *mut WrenVM, parent_fn: *mut ObjFn, child_fn: *mut ObjFn)
        -> c_int;

    pub fn shimDefineVariable(
        vm: *mut WrenVM,
        module: *mut ObjModule,
        name: *const c_char,
        length: c_int,
    ) -> c_int;

    pub fn shimFindVariable(
        vm: *mut WrenVM,
        module: *mut ObjModule,
        name: *const c_char,
        length: c_int,
    ) -> c_int;

    pub fn shimModuleName(module: *mut ObjModule) -> *const c_char;

    pub fn shimModuleVariableCount(module: *mut ObjModule) -> c_int;

    pub fn shimEnsureMethodSymbol(
        vm: *mut WrenVM,
        signature: *const c_char,
        length: c_int,
    ) -> c_int;

    pub fn shimHasMethodSymbol(vm: *mut WrenVM, signature: *const c_char, length: usize) -> bool;

    pub fn shimMakeClosureHandle(vm: *mut WrenVM, func: *mut ObjFn) -> *mut WrenHandle;

    pub fn shimRunClosure(vm: *mut WrenVM, func: *mut ObjFn) -> WrenInterpretResult;

    pub fn shimPushRoot(vm: *mut WrenVM, func: *mut ObjFn);
    pub fn shimPopRoot(vm: *mut WrenVM);

    pub fn shimNewHostString(vm: *mut WrenVM, text: *const c_char, length: usize) -> *mut c_char;

    pub fn shimTypedFinalizer(data: *mut c_void);
    pub fn shimSlotIsTypedClass(vm: *mut WrenVM, slot: c_int) -> bool;
    pub fn shimSlotIsMapKey(vm: *mut WrenVM, slot: c_int) -> bool;
    pub fn shimCallSlots(vm: *mut WrenVM, method: *mut WrenHandle) -> c_int;
    pub fn shimHasCallingModule(vm: *mut WrenVM) -> bool;

    pub fn shimSlots(vm: *mut WrenVM) -> *const u64;
    pub fn shimTruncateSlots(vm: *mut WrenVM, count: c_int);

    pub fn shimSlotValue(vm: *mut WrenVM, slot: c_int) -> u64;
    pub fn shimSetSlotValue(vm: *mut WrenVM, slot: c_int, value: u64);
    pub fn shimValueString(value: u64, length: *mut c_int) -> *const c_char;
    pub fn shimValueList(value: u64, elements: *mut *const u64, count: *mut c_int) -> bool;
    pub fn shimValueMap(
        value: u64,
        entries: *mut *const u64,
        capacity: *mut c_int,
        count: *mut c_int,
    ) -> bool;
    pub fn shimValueIsFunction(value: u64) -> bool;
    pub fn shimValueTypedForeign(vm: *mut WrenVM, value: u64) -> *mut c_void;
    pub fn shimNewHandle(vm: *mut WrenVM, value: u64) -> *mut WrenHandle;
    pub fn shimHandleValue(handle: *mut WrenHandle) -> u64;
    pub fn shimModuleVariable(module: *mut ObjModule, index: c_int) -> u64;

    pub fn shimSetCallForeignFn(
        func: Option<
            unsafe extern "C" fn(
                vm: *mut WrenVM,
                method: *const c_void,
                slots: *const u64,
                count: c_int,
            ),
        >,
    );

    pub fn shimSetCompileFn(
        func: Option<
            unsafe extern "C" fn(
                vm: *mut WrenVM,
                module: *mut ObjModule,
                source: *const c_char,
                is_expression: bool,
                print_errors: bool,
            ) -> *mut ObjFn,
        >,
    );
}

/// `shimCallSlots`: no slots have been set up.
pub const SHIM_CALL_NO_SLOTS: c_int = -1;
/// `shimCallSlots`: a foreign method is running.
pub const SHIM_CALL_REENTRANT: c_int = -2;
/// `shimCallSlots`: the handle does not hold a method.
pub const SHIM_CALL_NOT_A_METHOD: c_int = -3;

// ── Debug hook API (feature = "debug") ─────────────────────────────────

#[cfg(feature = "debug")]
extern "C" {
    pub fn shimSetDebugHook(hook: Option<extern "C" fn(*mut WrenVM, *mut ObjFiber, *mut c_uchar)>);
    pub fn shimSetDebugErrorHook(hook: Option<extern "C" fn(*mut WrenVM, *mut ObjFiber)>);
    pub fn shimDebugFiberError(fiber: *mut ObjFiber) -> u64;
    /// Returns 1 if the pending error on `fiber` would be caught by a `Fiber.try`
    /// in the caller chain, 0 otherwise. Read-only; valid only while VM is parked.
    pub fn shimDebugFiberErrorIsCaught(fiber: *mut ObjFiber) -> c_int;
    /// The caller fiber of `fiber` (the fiber suspended waiting on it), or NULL.
    /// Read-only; valid only while the VM is parked.
    pub fn shimDebugFiberCaller(fiber: *mut ObjFiber) -> *mut ObjFiber;
    pub fn shimDebugFrameCount(fiber: *mut ObjFiber) -> c_int;
    /// Line of the instruction at a byte offset of a frame's function, or -1.
    pub fn shimDebugFrameLineAt(fiber: *mut ObjFiber, index: c_int, offset: c_int) -> c_int;
    pub fn shimDebugFrameName(fiber: *mut ObjFiber, index: c_int) -> *const c_char;
    pub fn shimDebugFrameModule(fiber: *mut ObjFiber, index: c_int) -> *const c_char;
    pub fn shimDebugFrameFn(fiber: *mut ObjFiber, index: c_int) -> *const c_void;
    pub fn shimDebugFrameIp(fiber: *mut ObjFiber, index: c_int) -> c_int;
    /// Render an arbitrary Wren Value (opaque u64 handle) to a C string.
    /// The handle is valid only while the VM is parked; Rust must not
    /// dereference it. Result is a pointer into a thread-local C buffer.
    pub fn shimDebugRenderValue(vm: *mut WrenVM, value: u64) -> *const c_char;
    /// Read the raw Value (opaque u64 handle) from frame `index`'s local
    /// slot `slot`. Returns NULL_VAL (NaN-tagged null) if out of bounds.
    pub fn shimDebugSlotValue(fiber: *mut ObjFiber, index: c_int, slot: c_int) -> u64;
    /// Value of a variable of an outer function that a frame's function uses.
    pub fn shimDebugUpvalue(fiber: *mut ObjFiber, index: c_int, upvalue: c_int) -> u64;
    /// Classify a value: 0=leaf, 1=list, 2=map, 3=instance.
    pub fn shimDebugValueKind(vm: *mut WrenVM, value: u64) -> c_int;
    /// Number of elements in a list value.
    pub fn shimDebugListLen(value: u64) -> c_int;
    /// Element at index `i` in a list value (NULL_VAL if out of bounds).
    pub fn shimDebugListAt(value: u64, i: c_int) -> u64;
    /// Allocated slot count of a map value.
    pub fn shimDebugMapCapacity(value: u64) -> c_int;
    /// Live entry count of a map value.
    pub fn shimDebugMapCount(value: u64) -> c_int;
    /// Whether slot `i` of a map holds a live (non-undefined) entry.
    pub fn shimDebugMapEntryInUse(value: u64, i: c_int) -> c_int;
    /// Key at slot `i` of a map (caller must check `shimDebugMapEntryInUse` first).
    pub fn shimDebugMapEntryKey(value: u64, i: c_int) -> u64;
    /// Value at slot `i` of a map (caller must check `shimDebugMapEntryInUse` first).
    pub fn shimDebugMapEntryValue(value: u64, i: c_int) -> u64;
    /// Class name of an instance value (never NULL; "" if unknown).
    pub fn shimDebugInstanceClassName(vm: *mut WrenVM, value: u64) -> *const c_char;
    /// Number of instance fields (from the class's numFields).
    pub fn shimDebugInstanceFieldCount(value: u64) -> c_int;
    /// Field value at index `i` of an instance (NULL_VAL if out of bounds).
    pub fn shimDebugInstanceFieldAt(value: u64, i: c_int) -> u64;
    /// Number of module-level variables in the module bound to frame `index`.
    pub fn shimDebugModuleVarCount(fiber: *mut ObjFiber, index: c_int) -> c_int;
    /// Name of module variable `i` in the module bound to frame `index`, or "".
    pub fn shimDebugModuleVarName(fiber: *mut ObjFiber, index: c_int, i: c_int) -> *const c_char;
    /// Value (opaque u64 handle) of module variable `i` in the module bound
    /// to frame `index`. Returns NULL_VAL if any argument is out of bounds.
    pub fn shimDebugModuleVarValue(fiber: *mut ObjFiber, index: c_int, i: c_int) -> u64;

    // ── Primitive-value extraction ──────────────────────────────────────────

    /// Returns 1 if `value` is Wren `null`, 0 otherwise.
    pub fn shimDebugValueIsNull(value: u64) -> c_int;
    /// Returns 1 if `value` is a Wren number, 0 otherwise.
    pub fn shimDebugValueIsNum(value: u64) -> c_int;
    /// Returns 1 if `value` is a Wren bool, 0 otherwise.
    pub fn shimDebugValueIsBool(value: u64) -> c_int;
    /// Returns 1 if `value` is a Wren string, 0 otherwise.
    pub fn shimDebugValueIsString(value: u64) -> c_int;
    /// Extract the f64 from a Wren number value. Only call if `shimDebugValueIsNum` != 0.
    pub fn shimDebugValueAsNum(value: u64) -> c_double;
    /// Returns 1 if `value` is Wren `true`, 0 if `false`. Only call if `shimDebugValueIsBool` != 0.
    pub fn shimDebugValueAsBool(value: u64) -> c_int;
    /// Returns the C string pointer for a Wren string value. Valid while VM is parked.
    /// Only call if `shimDebugValueIsString` != 0.
    pub fn shimDebugValueAsCStr(value: u64) -> *const c_char;
}

// ── Optional module bindings ───────────────────────────────────────────

extern "C" {
    pub fn wrenRandomBindForeignClass(
        vm: *mut WrenVM,
        module: *const c_char,
        class_name: *const c_char,
    ) -> WrenForeignClassMethods;

    pub fn wrenRandomBindForeignMethod(
        vm: *mut WrenVM,
        class_name: *const c_char,
        is_static: bool,
        signature: *const c_char,
    ) -> WrenForeignMethodFn;

    pub fn wrenMetaBindForeignMethod(
        vm: *mut WrenVM,
        class_name: *const c_char,
        is_static: bool,
        signature: *const c_char,
    ) -> WrenForeignMethodFn;
}
