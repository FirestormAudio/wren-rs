//! C-Wren bytecode backend — compile with the Rust frontend, execute on the C VM.
//!
//! This module takes the Rust compiler's IR output (`Vec<Instruction>`,
//! `Vec<Value>`, `Vec<Span>`) and serializes it into C-compatible bytecode,
//! then executes it on the real C Wren VM (from `ext/wren/`).
//!
//! # Architecture
//!
//! ```text
//! .wren source
//!   → wren-syntax (lexer + parser → AST)
//!   → Compiler::compile() (AST → Vec<Instruction>)
//!   → serialize.rs (remap jumps, encode bytes)
//!   → shim.c (construct ObjFn, populate code/constants)
//!   → wrenCall() (execute on C VM with computed gotos)
//! ```
//!
//! # Usage
//!
//! ```no_run
//! use wren_core::vm::CWrenVm;
//!
//! let mut vm = CWrenVm::new(|text| print!("{text}"));
//! let result = vm.interpret("main", r#"System.print("Hello from C backend!")"#);
//! assert!(result.is_ok());
//! ```

/// The C VM. Its handles are part of the slot API.
pub use wren_vm_sys as ffi;

mod context;
#[cfg(feature = "debug")]
pub mod debug;
#[allow(missing_docs)]
pub mod opcodes;
pub mod serialize;
#[cfg(feature = "debug")]
pub use self::debug::{
    render_primitive, BreakpointSpec, Breakpoints, DebugHook, DebugSession, DebugStop, Detach,
    EvalOutcome, ExceptionFilters, FnBreakInput, FrameInfo, FunctionBreakpoints, NewLine,
    OutputWriter, Pause, Program, Resume, Scope, ThreadInfo, ValueKind, Variable,
};
mod trampolines;

pub(crate) use self::trampolines::CSlotApi;
use self::trampolines::{call_foreign, BoundMethod, BoundMethods, BuiltIn};

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::rc::Rc;

use crate::error::{CompileError, RuntimeError, StackFrame, WrenError, WrenResult};
use crate::foreign::{
    Finalizer, ForeignClassRegistry, ForeignMethodRegistry, FromSlot, Handle, HandleTable,
    IntoWren, Lent, NewSlots, Out, RawVm, Value as WrenValue, WrenForeign, WrenSlotApi, WrenType,
};
use crate::objects::{FinalizerFn, ForeignMethodFn, ObjFunction};
use wren_compiler::Compiler;
use wren_compiler::Value;

use wren_syntax::modules;

use self::context::CBackendContext;
use self::ffi::WrenInterpretResult;
use self::serialize::SerializedFunction;

// ── Type aliases ───────────────────────────────────────────────────────

type ResolveModuleFn = Option<Box<dyn Fn(&str, &str) -> Option<String>>>;
type LoadModuleFn = Option<Box<dyn Fn(&str) -> Option<String>>>;

// ── Write callback trampoline ──────────────────────────────────────────

/// User-provided write function stored as user data on the C VM.
///
/// The first two fields are the C side's `ShimUserData`.
#[repr(C)]
struct UserData {
    finalize_symbol: Cell<c_int>,
    /// Whether something borrows from the slots and objects of the VM, or it is
    /// cleaning up an object.
    lent: Cell<bool>,
    write_fn: Box<dyn Fn(&str)>,
    /// What went wrong since the last [`UserData::take_errors`].
    errors: RefCell<RuntimeError>,
    /// Optional module name resolver.
    resolve_module_fn: ResolveModuleFn,
    /// Optional module source loader.
    load_module_fn: LoadModuleFn,
    /// Optional Rust foreign method registry.
    method_registry: Option<ForeignMethodRegistry>,
    /// Optional Rust foreign class registry.
    class_registry: Option<ForeignClassRegistry>,
    /// Foreign methods the C VM refers to.
    bound_methods: RefCell<BoundMethods>,
    /// Modules that are not the built-in ones, although they have such a name.
    replaced_modules: RefCell<HashSet<String>>,
    /// Where the classes of foreign types are.
    classes: RefCell<HashMap<TypeId, ClassVariable>>,
    handles: Rc<HandleTable>,
}

/// A module variable. Modules are never freed, and keep the order of variables.
#[derive(Clone, Copy)]
struct ClassVariable {
    module: *mut ffi::ObjModule,
    index: c_int,
}

impl UserData {
    /// Note that the host provides the code for `module`.
    fn provides(&self, module: &str) {
        if modules::BUILT_IN.contains(&module) {
            let mut replaced = self.replaced_modules.borrow_mut();
            replaced.insert(module.to_string());
        }
    }

    fn is_built_in(&self, module: &str) -> bool {
        modules::BUILT_IN.contains(&module) && !self.replaced_modules.borrow().contains(module)
    }

    /// Take the errors reported during a call into the VM that just ended.
    fn take_errors(&self) -> RuntimeError {
        self.errors.take()
    }

    /// The errors of a call into the VM that succeeded are not returned to the
    /// host. These come from using the "meta" module.
    fn log_errors(&self) {
        for error in self.take_errors().compile_errors {
            log::error!("{error}");
        }
    }
}

unsafe extern "C" fn write_trampoline(vm: *mut ffi::WrenVM, text: *const c_char) {
    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if user_data.is_null() {
        return;
    }
    let ud = unsafe { &*(user_data as *const UserData) };
    (ud.write_fn)(&unsafe { CStr::from_ptr(text) }.to_string_lossy());
}

unsafe extern "C" fn error_trampoline(
    vm: *mut ffi::WrenVM,
    error_type: ffi::WrenErrorType,
    module: *const c_char,
    line: c_int,
    message: *const c_char,
) {
    unsafe fn text(text: *const c_char) -> String {
        if text.is_null() {
            return "?".to_string();
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }

    let message = unsafe { text(message) };
    let user_data = unsafe { &*(ffi::wrenGetUserData(vm) as *const UserData) };
    let mut errors = user_data.errors.borrow_mut();
    match error_type {
        // The Rust compiler reports its errors itself.
        ffi::WrenErrorType::Compile => {}
        ffi::WrenErrorType::Runtime => {
            errors.message = message;
            errors.trace.clear();
        }
        ffi::WrenErrorType::StackTrace => errors.trace.push(StackFrame {
            module: unsafe { text(module) },
            line: line.try_into().unwrap_or(0),
            function: message,
        }),
    }
}

// ── Module resolution trampolines ──────────────────────────────────────

/// C callback for `WrenResolveModuleFn`. Delegates to the Rust closure
/// stored in `UserData`. The C VM copies the returned name and then frees it
/// with its own allocator, so it has to come from there too.
unsafe extern "C" fn resolve_module_trampoline(
    vm: *mut ffi::WrenVM,
    importer: *const c_char,
    name: *const c_char,
) -> *const c_char {
    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if user_data.is_null() {
        return std::ptr::null();
    }
    let ud = unsafe { &*(user_data as *const UserData) };
    let resolve_fn = match &ud.resolve_module_fn {
        Some(f) => f,
        None => return std::ptr::null(),
    };

    let importer_str = if importer.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(importer) }.to_str().unwrap_or("")
    };
    let name_str = if name.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("")
    };

    match resolve_fn(importer_str, name_str) {
        // The C API is NUL-terminated, so such a name cannot be represented.
        Some(resolved) if resolved.contains('\0') => std::ptr::null(),
        Some(resolved) => unsafe {
            ffi::shimNewHostString(vm, resolved.as_ptr().cast(), resolved.len())
        },
        None => std::ptr::null(),
    }
}

/// C callback for `WrenLoadModuleFn`. Delegates to the Rust closure
/// stored in `UserData`. Returns a `WrenLoadModuleResult` whose `source`
/// is allocated via `CString::into_raw()` and freed in `load_module_complete`.
unsafe extern "C" fn load_module_trampoline(
    vm: *mut ffi::WrenVM,
    name: *const c_char,
) -> ffi::WrenLoadModuleResult {
    let empty = ffi::WrenLoadModuleResult {
        source: std::ptr::null(),
        on_complete: None,
        user_data: std::ptr::null_mut(),
    };

    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if user_data.is_null() {
        return empty;
    }
    let ud = unsafe { &*(user_data as *const UserData) };
    let load_fn = match &ud.load_module_fn {
        Some(f) => f,
        None => return empty,
    };

    let name_str = if name.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("")
    };

    match load_fn(name_str) {
        Some(source) => match CString::new(source) {
            Ok(c_str) => {
                ud.provides(name_str);
                ffi::WrenLoadModuleResult {
                    source: c_str.into_raw().cast_const(),
                    on_complete: Some(load_module_complete),
                    user_data: std::ptr::null_mut(),
                }
            }
            Err(_) => empty,
        },
        None => empty,
    }
}

/// Cleanup callback for `WrenLoadModuleResult` — reclaims the `CString`
/// we allocated in `load_module_trampoline`.
unsafe extern "C" fn load_module_complete(
    _vm: *mut ffi::WrenVM,
    _name: *const c_char,
    result: ffi::WrenLoadModuleResult,
) {
    if !result.source.is_null() {
        drop(unsafe { CString::from_raw(result.source.cast_mut()) });
    }
}

// ── Compile-module trampoline ──────────────────────────────────────────

/// Implements `wrenCompile` with the Rust compiler. The VM calls this for
/// imported modules and for the "meta" module.
unsafe extern "C" fn compile_trampoline(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    source: *const c_char,
    is_expression: bool,
    print_errors: bool,
) -> *mut ffi::ObjFn {
    // Recover the source string.
    let source_str = if source.is_null() {
        ""
    } else {
        match unsafe { CStr::from_ptr(source) }.to_str() {
            Ok(s) => s,
            Err(_) => return std::ptr::null_mut(),
        }
    };

    match unsafe { compile_source(vm, c_module, source_str, is_expression) } {
        Ok(c_fn) => c_fn,
        Err(error) => {
            if print_errors {
                let user_data = unsafe { ffi::wrenGetUserData(vm) } as *const UserData;
                let mut errors = unsafe { (*user_data).errors.borrow_mut() };
                errors.compile_errors.push(error);
            }
            std::ptr::null_mut()
        }
    }
}

/// Compile `source`, which is either the top-level code of `c_module` or an
/// expression to evaluate in it. The result is not rooted.
unsafe fn compile_source(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    source: &str,
    is_expression: bool,
) -> Result<*mut ffi::ObjFn, CompileError> {
    let ctx = unsafe { CBackendContext::new(vm, c_module) };
    let unit = if is_expression {
        Compiler::compile_expression(&ctx, source)?
    } else {
        Compiler::compile(&ctx, source)?
    };

    #[cfg(feature = "debug")]
    debug::register_class_fields(unit.debug_classes);

    let serialized = serialize::serialize(
        &unit.function,
        &ctx.function_pool_inner(),
        &serialize::LineTable::new(source),
    );
    let string_pool = ctx.string_pool_inner();
    Ok(unsafe { build_c_function_static(vm, c_module, &unit.function, &serialized, &string_pool) })
}

/// Build a C `ObjFn` tree from serialized bytecode (free function version).
///
/// This is the same logic as `CWrenVm::build_c_function()` but callable as
/// a standalone function so the compile-module trampoline can use it without
/// requiring a `CWrenVm` reference.
unsafe fn build_c_function_static(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    function: &ObjFunction,
    serialized: &SerializedFunction,
    string_pool: &wren_compiler::StringPool,
) -> *mut ffi::ObjFn {
    unsafe {
        let c_fn = new_c_function(vm, c_module, function, serialized);
        // The C VM has room for only eight temporary roots, so this is the only
        // one taken here: nested functions are reachable through their parent.
        ffi::shimPushRoot(vm, c_fn);
        fill_c_function(vm, c_module, c_fn, function, serialized, string_pool);
        ffi::shimPopRoot(vm);
        c_fn
    }
}

/// Allocate an empty, unrooted C `ObjFn` for `function`.
unsafe fn new_c_function(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    function: &ObjFunction,
    serialized: &SerializedFunction,
) -> *mut ffi::ObjFn {
    unsafe {
        ffi::shimNewFunction(
            vm,
            c_module,
            serialized.max_slots,
            function.arity as c_int,
            function.upvalue_captures.len() as c_int,
        )
    }
}

/// Fill in `c_fn`, which must be reachable by the garbage collector.
unsafe fn fill_c_function(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    c_fn: *mut ffi::ObjFn,
    function: &ObjFunction,
    serialized: &SerializedFunction,
    string_pool: &wren_compiler::StringPool,
) {
    // Set debug name.
    let name = &function.name;
    unsafe {
        ffi::shimSetFunctionName(vm, c_fn, name.as_ptr().cast(), name.len() as c_int);
    }

    // Add constants. The nested functions are in the same order.
    let mut nested_functions = serialized.nested_functions.iter().peekable();
    for (const_idx, value) in function.constants.iter().enumerate() {
        let nested = nested_functions.next_if(|(idx, _, _)| usize::from(*idx) == const_idx);
        if let Some((_, nested_serialized, nested_fn)) = nested {
            unsafe {
                // Attach the child before filling it in, so that it is reachable.
                let nested = new_c_function(vm, c_module, nested_fn, nested_serialized);
                ffi::shimAddFnConstant(vm, c_fn, nested);
                fill_c_function(
                    vm,
                    c_module,
                    nested,
                    nested_fn,
                    nested_serialized,
                    string_pool,
                );
            }
        } else {
            unsafe { add_constant_to_c_fn_static(vm, c_fn, value, string_pool) };
        }
    }

    // Emit bytecode.
    if !serialized.code.is_empty() {
        unsafe {
            ffi::shimEmitBytes(
                vm,
                c_fn,
                serialized.code.as_ptr(),
                serialized.code.len() as c_int,
            );
        }
    }

    // Fill source line info (one entry per bytecode byte).
    if !serialized.code.is_empty() {
        unsafe {
            if serialized.source_lines.len() == serialized.code.len() {
                ffi::shimSetSourceLines(
                    vm,
                    c_fn,
                    serialized.source_lines.as_ptr(),
                    serialized.code.len() as c_int,
                );
            } else {
                // Defensive fallback only: `source_lines` is built as
                // `vec![0; code.len()]`, so the lengths always match by
                // construction and this branch is unreachable today. Kept so a
                // future change that decouples the two can never desync the
                // C-side `sourceLines` buffer from the bytecode length.
                ffi::shimFillSourceLines(vm, c_fn, 0, serialized.code.len() as c_int);
            }
        }
    }

    // Register debug info keyed by ObjFn* for the debugger.
    #[cfg(feature = "debug")]
    if debug::is_attached() {
        debug::register_debug_info(
            c_fn as usize,
            serialized.debug_locals.clone(),
            serialized.debug_upvalues.clone(),
        );
    }
}

/// Add a Rust `Value` as a constant in a C function's constant pool (free function version).
unsafe fn add_constant_to_c_fn_static(
    vm: *mut ffi::WrenVM,
    c_fn: *mut ffi::ObjFn,
    value: &Value,
    string_pool: &wren_compiler::StringPool,
) {
    match value {
        Value::Number(n) => {
            unsafe { ffi::shimAddNumConstant(vm, c_fn, *n) };
        }
        Value::Null => {
            unsafe { ffi::shimAddNullConstant(vm, c_fn) };
        }
        Value::True => {
            unsafe { ffi::shimAddBoolConstant(vm, c_fn, 1) };
        }
        Value::False => {
            unsafe { ffi::shimAddBoolConstant(vm, c_fn, 0) };
        }
        Value::String(string_id) => {
            let bytes = string_pool.get(*string_id);
            unsafe {
                ffi::shimAddStringConstant(vm, c_fn, bytes.as_ptr().cast(), bytes.len() as c_int);
            }
        }
        Value::Function(_) => {
            // Nested functions are handled separately.
            unsafe { ffi::shimAddNullConstant(vm, c_fn) };
        }
        Value::Undefined => {
            unsafe { ffi::shimAddNullConstant(vm, c_fn) };
        }
    }
}

// ── Binding foreign methods and classes ────────────────────────────────

/// The text of a name passed by the C VM.
unsafe fn name<'a>(text: *const c_char) -> &'a str {
    if text.is_null() {
        return "";
    }
    unsafe { CStr::from_ptr(text) }.to_str().unwrap_or("")
}

/// C callback for `WrenBindForeignMethodFn`. Looks for methods registered by
/// the host first, and then in the built-in optional modules.
unsafe extern "C" fn bind_foreign_method_trampoline(
    vm: *mut ffi::WrenVM,
    c_module: *const c_char,
    c_class: *const c_char,
    is_static: bool,
    c_signature: *const c_char,
) -> ffi::WrenForeignMethodFn {
    let (module, class, signature) = unsafe { (name(c_module), name(c_class), name(c_signature)) };
    let ud = unsafe { &*(ffi::wrenGetUserData(vm) as *const UserData) };

    let registered = || {
        let registry = ud.method_registry.as_ref()?;
        let method = registry.bind(module, class, is_static, signature)?;
        Some(BoundMethod::Rust(method))
    };
    let is_built_in = ud.is_built_in(module);
    let built_in = || {
        // SAFETY: the names are from the VM.
        let (function, slots, rest) = match (module, class) {
            _ if !is_built_in => return None,
            ("random", "Random") if !is_static => {
                let function = unsafe {
                    ffi::wrenRandomBindForeignMethod(vm, c_class, is_static, c_signature)
                };
                (function, &[WrenType::Foreign][..], Some(WrenType::Num))
            }
            ("meta", "Meta") if is_static => {
                let function =
                    unsafe { ffi::wrenMetaBindForeignMethod(vm, c_class, is_static, c_signature) };
                let slots = &[WrenType::Unknown, WrenType::String][..];
                (function, slots, Some(WrenType::Bool))
            }
            _ => return None,
        };
        Some(BoundMethod::BuiltIn(BuiltIn {
            function: function?,
            slots,
            rest,
            needs_caller: signature.starts_with("compile_("),
        }))
    };
    let key = (
        module.to_string(),
        class.to_string(),
        is_static,
        Some(signature.to_string()),
        is_built_in,
    );
    let mut bound = ud.bound_methods.borrow_mut();
    bound.bind(key, || registered().or_else(built_in))
}

/// C callback for `WrenBindForeignClassFn`. Looks for classes registered by the
/// host first, and then in the built-in optional modules.
unsafe extern "C" fn bind_foreign_class_trampoline(
    vm: *mut ffi::WrenVM,
    c_module: *const c_char,
    c_class: *const c_char,
) -> ffi::WrenForeignClassMethods {
    let (module, class) = unsafe { (name(c_module), name(c_class)) };
    let ud = unsafe { &*(ffi::wrenGetUserData(vm) as *const UserData) };

    let registered = ud
        .class_registry
        .as_ref()
        .and_then(|registry| registry.bind(module, class));
    let is_built_in = ud.is_built_in(module);
    let (allocate, finalize) = match registered {
        Some(methods) => {
            let finalize = match methods.finalize {
                Finalizer::None => None,
                Finalizer::DropValue => Some(ffi::shimTypedFinalizer as FinalizerFn),
                Finalizer::Raw(finalizer) => Some(finalizer),
            };
            (Some(BoundMethod::Rust(methods.allocate)), finalize)
        }
        None if is_built_in && (module, class) == ("random", "Random") => {
            // SAFETY: the names are from the VM.
            let methods = unsafe { ffi::wrenRandomBindForeignClass(vm, c_module, c_class) };
            let allocate = methods.allocate.map(|function| {
                BoundMethod::BuiltIn(BuiltIn {
                    function,
                    // The arguments are for the constructor.
                    slots: &[],
                    rest: None,
                    needs_caller: false,
                })
            });
            (allocate, methods.finalize)
        }
        // The VM would call a null pointer to create an object.
        None => {
            let message = format!("there is no foreign class '{class}' in module '{module}'");
            let allocate = move |_: &dyn WrenSlotApi| Err(WrenError::Foreign(message.clone()));
            let allocate = ForeignMethodFn::Closure(Rc::new(allocate));
            (Some(BoundMethod::Rust(allocate)), None)
        }
    };
    let key = (
        module.to_string(),
        class.to_string(),
        true,
        None,
        is_built_in,
    );
    ffi::WrenForeignClassMethods {
        allocate: ud.bound_methods.borrow_mut().bind(key, || allocate),
        finalize,
    }
}

// ── Main VM wrapper ────────────────────────────────────────────────────

/// A Wren VM that compiles source code using the Rust frontend and
/// executes the resulting bytecode on the C Wren VM.
pub struct CWrenVm {
    vm: *mut ffi::WrenVM,
    /// Only used through the C VM's user data pointer, but owned here.
    user_data: Box<UserData>,
}

impl CWrenVm {
    /// Create a new `CWrenVm` with the given write function for `System.print`.
    ///
    /// The write function receives each piece of text output by the Wren program, with
    /// other characters in place of invalid UTF-8.
    pub fn new(write_fn: impl Fn(&str) + 'static) -> Self {
        Self::new_internal(write_fn, None, None, None, None)
    }

    /// Create a new `CWrenVm` with module resolution support.
    ///
    /// - `write_fn`: receives each piece of text output by the Wren program.
    /// - `resolve_fn`: resolves an imported module name relative to the importer.
    ///   Takes `(importer, imported_name)` and returns the canonical module name.
    /// - `load_fn`: loads module source by canonical name. Returns `Some(source)`
    ///   or `None` if the module is not found.
    pub fn with_modules(
        write_fn: impl Fn(&str) + 'static,
        resolve_fn: impl Fn(&str, &str) -> Option<String> + 'static,
        load_fn: impl Fn(&str) -> Option<String> + 'static,
    ) -> Self {
        Self::new_internal(
            write_fn,
            Some(Box::new(resolve_fn)),
            Some(Box::new(load_fn)),
            None,
            None,
        )
    }

    /// Create a new `CWrenVm` that loads imported modules from files.
    ///
    /// `program` is the name of the module that will be interpreted. See
    /// [`modules`] for how it should be named and how imports are resolved.
    pub fn with_files(write_fn: impl Fn(&str) + 'static, program: &str) -> Self {
        let program = program.to_string();
        Self::with_modules(
            write_fn,
            move |importer, name| Some(modules::resolve_import(&program, importer, name)),
            |module| {
                if modules::BUILT_IN.contains(&module) {
                    return None;
                }
                std::fs::read_to_string(modules::module_file(module)).ok()
            },
        )
    }

    /// Create a new `CWrenVm` with Rust foreign method & class registries.
    ///
    /// This enables using `#[derive(WrenForeign)]` and `#[wren_methods]`
    /// macros with the C backend.
    pub fn with_foreign(
        write_fn: impl Fn(&str) + 'static,
        resolve_fn: ResolveModuleFn,
        load_fn: LoadModuleFn,
        method_registry: ForeignMethodRegistry,
        class_registry: ForeignClassRegistry,
    ) -> Self {
        Self::new_internal(
            write_fn,
            resolve_fn,
            load_fn,
            Some(method_registry),
            Some(class_registry),
        )
    }

    fn new_internal(
        write_fn: impl Fn(&str) + 'static,
        resolve_fn: ResolveModuleFn,
        load_fn: LoadModuleFn,
        method_registry: Option<ForeignMethodRegistry>,
        class_registry: Option<ForeignClassRegistry>,
    ) -> Self {
        static SET_CALLBACKS: std::sync::Once = std::sync::Once::new();

        let has_resolve = resolve_fn.is_some();
        let has_load = load_fn.is_some();
        log::debug!(
            "CWrenVm::new_internal: starting (has_load={has_load}, has_resolve={has_resolve})"
        );
        let user_data = Box::new(UserData {
            finalize_symbol: Cell::new(-1),
            lent: Cell::new(false),
            write_fn: Box::new(write_fn),
            errors: RefCell::default(),
            resolve_module_fn: resolve_fn,
            load_module_fn: load_fn,
            method_registry,
            class_registry,
            bound_methods: RefCell::default(),
            replaced_modules: RefCell::default(),
            classes: RefCell::default(),
            handles: HandleTable::new(),
        });

        unsafe {
            let mut config: ffi::WrenConfiguration = std::mem::zeroed();
            ffi::wrenInitConfiguration(&raw mut config);
            config.write_fn = Some(write_trampoline);
            config.error_fn = Some(error_trampoline);
            config.user_data = std::ptr::addr_of!(*user_data) as *mut std::ffi::c_void;

            if has_resolve {
                config.resolve_module_fn = Some(resolve_module_trampoline);
            }
            if has_load {
                config.load_module_fn = Some(load_module_trampoline);
            }

            // Always bind foreign methods/classes for built-in optional modules
            // (random, meta).
            config.bind_foreign_method_fn = Some(bind_foreign_method_trampoline);
            config.bind_foreign_class_fn = Some(bind_foreign_class_trampoline);

            // Install the callbacks BEFORE wrenNewVM because the
            // core module is compiled inside wrenNewVM → wrenInitializeCore.
            SET_CALLBACKS.call_once(|| {
                ffi::shimSetCompileFn(Some(compile_trampoline));
                ffi::shimSetCallForeignFn(Some(call_foreign));
            });

            let vm = ffi::wrenNewVM(&raw mut config);
            assert!(!vm.is_null(), "wrenNewVM returned null");
            log::debug!("CWrenVm::new_internal: wrenNewVM returned, initialising core");

            // The C VM needs to be initialized with the core module first.
            // We do this by interpreting an empty string, which triggers
            // core module setup without executing any user code.
            let module = CString::new("__init__").unwrap();
            let source = CString::new("").unwrap();
            ffi::wrenInterpret(vm, module.as_ptr(), source.as_ptr());
            log::debug!("CWrenVm::new_internal: core init done");

            user_data.handles.open(vm);
            Self { vm, user_data }
        }
    }

    /// Compile and execute Wren source code.
    ///
    /// Uses the Rust compiler frontend to produce bytecode, serializes it
    /// to C format, and executes on the C VM.
    pub fn interpret(&mut self, module_name: &str, source: &str) -> WrenResult<()> {
        // 1. Create or get the C module.
        let c_module_name = CString::new(module_name)
            .map_err(|_| WrenError::InvalidModuleName(module_name.to_string()))?;
        let c_module = unsafe { ffi::shimGetOrCreateModule(self.vm, c_module_name.as_ptr()) };

        self.user_data.provides(module_name);

        // 2. Compile with the Rust frontend.
        let c_fn = unsafe { compile_source(self.vm, c_module, source, false)? };

        // 3. Execute on the C VM.
        unsafe {
            let result = ffi::shimRunClosure(self.vm, c_fn);
            finish_run(self.vm, result)
        }
    }

    /// The value of a top-level variable, such as a function to call later.
    ///
    /// This and calls from Rust use the slots of [`WrenSlotApi`] themselves.
    pub fn variable(&mut self, module: &str, name: &str) -> WrenResult<WrenValue<'_>> {
        self.get_variable(module, name, 0)?;
        Ok(self.result())
    }

    /// Create a Wren value.
    pub fn create(&mut self, value: impl IntoWren) -> WrenResult<Handle> {
        let slot = self.get_slot_count();
        // SAFETY: the VM is live.
        let _slots = unsafe { NewSlots::new(self.vm) };
        self.ensure_slots(slot + 1);
        // SAFETY: the slot exists, and nothing uses those after it.
        value.into_wren(unsafe { Out::new(self.vm, slot, slot + 1) })?;
        Handle::from_slot(self, slot)
    }

    /// The value in slot 0, which must exist.
    pub(crate) fn result(&mut self) -> WrenValue<'_> {
        // SAFETY: as long as the VM is borrowed, nothing can change the slot or
        // run a garbage collection.
        unsafe { WrenValue::new(self.vm, ffi::shimSlotValue(self.vm, 0)) }
    }

    pub(crate) fn raw(&mut self) -> *mut ffi::WrenVM {
        self.vm
    }

    /// Attach a debugger hook to this VM's thread. Call before `interpret`.
    #[cfg(feature = "debug")]
    pub fn attach_debugger(&mut self, hook: DebugHook) {
        debug::install(hook);
    }

    /// Detach the debugger, signalling termination to the controller.
    #[cfg(feature = "debug")]
    pub fn detach_debugger(&mut self) {
        debug::uninstall();
    }
}

// ── WrenSlotApi implementation for CWrenVm ─────────────────────────────

impl RawVm for CWrenVm {
    fn raw_vm(&self) -> *mut ffi::WrenVM {
        assert!(!self.user_data.lent.get(), "the VM is in use");
        self.vm
    }

    fn lend(&self) -> Lent<'_> {
        Lent::new(Some(&self.user_data.lent))
    }
}

impl WrenSlotApi for CWrenVm {}

/// Turn the result of running code on `vm` into the errors reported meanwhile.
///
/// # Safety
/// `vm` must have been created by [`CWrenVm`].
pub(crate) unsafe fn finish_run(
    vm: *mut ffi::WrenVM,
    result: WrenInterpretResult,
) -> WrenResult<()> {
    let user_data = unsafe { &*(ffi::wrenGetUserData(vm) as *const UserData) };
    if result == WrenInterpretResult::Success {
        user_data.log_errors();
        return Ok(());
    }
    Err(user_data.take_errors().into())
}

/// The table with the handles of `vm`.
///
/// # Safety
/// `vm` must be the live VM of a [`CWrenVm`].
pub(crate) unsafe fn handle_table<'a>(vm: *mut ffi::WrenVM) -> &'a Rc<HandleTable> {
    unsafe { &(*(ffi::wrenGetUserData(vm) as *const UserData)).handles }
}

/// The class for objects that hold a `T`.
///
/// # Safety
/// `vm` must be the live VM of a [`CWrenVm`].
pub(crate) unsafe fn class_value<T: WrenForeign>(vm: *mut ffi::WrenVM) -> WrenResult<u64> {
    let user_data = unsafe { &*(ffi::wrenGetUserData(vm) as *const UserData) };
    let known = user_data.classes.borrow().get(&TypeId::of::<T>()).copied();
    let variable = match known {
        Some(variable) => variable,
        None => {
            let (module, class) = (T::module_name(), T::class_name());
            let api = CSlotApi { vm };
            if !api.has_module(module) {
                return Err(format!("there is no module '{module}'").into());
            }
            if !api.has_variable(module, class) {
                let message = format!("there is no variable '{class}' in '{module}'");
                return Err(message.into());
            }
            let c_module = CString::new(module).unwrap_or_default();
            // SAFETY: the module and the variable exist.
            let variable = unsafe {
                let module = ffi::shimGetOrCreateModule(vm, c_module.as_ptr());
                let (name, length) = (class.as_ptr().cast(), class.len() as c_int);
                let index = ffi::shimFindVariable(vm, module, name, length);
                ClassVariable { module, index }
            };
            let mut classes = user_data.classes.borrow_mut();
            classes.insert(TypeId::of::<T>(), variable);
            variable
        }
    };
    // SAFETY: the variable exists.
    Ok(unsafe { ffi::shimModuleVariable(variable.module, variable.index) })
}

impl Drop for CWrenVm {
    fn drop(&mut self) {
        self.user_data.handles.close();
        // `user_data` is dropped after this: finalizers run here, and the VM
        // refers to the bound methods.
        unsafe { ffi::wrenFreeVM(self.vm) };
    }
}
