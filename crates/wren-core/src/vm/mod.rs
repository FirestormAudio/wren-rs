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
//!   → optimize() (constant fold, peephole, DCE)
//!   → serialize.rs (defuse superinstrs, remap jumps, encode bytes)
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

mod context;
#[cfg(feature = "debug")]
pub mod debug;
#[allow(missing_docs, non_camel_case_types)]
pub mod ffi;
#[allow(missing_docs)]
pub mod opcodes;
pub mod serialize;
#[cfg(feature = "debug")]
pub use self::debug::{
    BreakpointSpec, Breakpoints, DebugSession, DebugStop, Detach, EvalOutcome, ExceptionFilters,
    FnBreakInput, FrameInfo, FunctionBreakpoints, OutputWriter, Pause, Scope, ThreadInfo, Variable,
};
mod trampolines;

use self::trampolines::{register_c_finalizer, register_c_foreign_method, release_vm_slots};

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::sync::{Arc, Mutex};

use crate::compiler::{Compiler, Instruction};
use crate::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenSlotApi, WrenType};
use crate::objects::ObjFunction;
use crate::value::Value;
use wren_syntax::ast::Diagnostic;
use wren_syntax::Span;

use self::context::CBackendContext;
use self::ffi::WrenInterpretResult;
use self::serialize::SerializedFunction;

// ── Error type ─────────────────────────────────────────────────────────

/// Errors that can occur in the C backend pipeline.
#[derive(Debug)]
pub enum CBackendError {
    /// The Rust compiler failed to compile the source.
    CompileError {
        /// Human-readable error message.
        message: String,
        /// Structured diagnostics from the compiler.
        diagnostics: Vec<Diagnostic>,
        /// The source code that failed to compile.
        source: String,
    },
    /// The C VM returned a runtime error.
    RuntimeError(String),
    /// FFI / null pointer error.
    NullPointer(&'static str),
}

impl std::fmt::Display for CBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CompileError { message, .. } => write!(f, "compile error: {message}"),
            Self::RuntimeError(msg) => write!(f, "runtime error: {msg}"),
            Self::NullPointer(ctx) => write!(f, "null pointer: {ctx}"),
        }
    }
}

impl std::error::Error for CBackendError {}

impl From<crate::error::WrenError> for CBackendError {
    fn from(e: crate::error::WrenError) -> Self {
        match e {
            crate::error::WrenError::Compile {
                diagnostics,
                source,
                ..
            } => Self::CompileError {
                message: diagnostics
                    .iter()
                    .map(|d| d.message.clone())
                    .collect::<Vec<_>>()
                    .join("; "),
                diagnostics,
                source,
            },
            crate::error::WrenError::Runtime { message } => Self::RuntimeError(message),
            crate::error::WrenError::Foreign(msg) => Self::RuntimeError(msg),
        }
    }
}

/// Result type for C backend operations.
pub type Result<T> = std::result::Result<T, CBackendError>;

// ── Type aliases ───────────────────────────────────────────────────────

type ResolveModuleFn = Option<Box<dyn Fn(&str, &str) -> Option<String>>>;
type LoadModuleFn = Option<Box<dyn Fn(&str) -> Option<String>>>;

// ── Write callback trampoline ──────────────────────────────────────────

/// User-provided write function stored as user data on the C VM.
struct UserData {
    write_fn: Box<dyn Fn(&str)>,
    /// Captured runtime error messages from the C VM error callback.
    runtime_errors: Arc<Mutex<Vec<String>>>,
    /// Optional module name resolver.
    resolve_module_fn: ResolveModuleFn,
    /// Optional module source loader.
    load_module_fn: LoadModuleFn,
    /// Optional Rust foreign method registry.
    method_registry: Option<ForeignMethodRegistry>,
    /// Optional Rust foreign class registry.
    class_registry: Option<ForeignClassRegistry>,
    /// Raw pointer to the C VM (for slot API dispatch in foreign calls).
    /// Set after wrenNewVM returns.
    vm_ptr: std::cell::Cell<*mut ffi::WrenVM>,
    /// Trampoline indices registered by this VM's methods; returned to the
    /// free-list when the VM is dropped so they can be reused.
    registered_method_indices: std::cell::RefCell<Vec<usize>>,
    /// Finalizer trampoline indices; returned to the free-list on VM drop.
    registered_finalizer_indices: std::cell::RefCell<Vec<usize>>,
}

unsafe extern "C" fn write_trampoline(vm: *mut ffi::WrenVM, text: *const c_char) {
    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if user_data.is_null() {
        return;
    }
    let ud = unsafe { &*(user_data as *const UserData) };
    if let Ok(s) = unsafe { CStr::from_ptr(text) }.to_str() {
        (ud.write_fn)(s);
    }
}

unsafe extern "C" fn error_trampoline(
    vm: *mut ffi::WrenVM,
    error_type: ffi::WrenErrorType,
    module: *const c_char,
    line: c_int,
    message: *const c_char,
) {
    let msg = if message.is_null() {
        "(null)"
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_str()
            .unwrap_or("(invalid utf8)")
    };

    match error_type {
        ffi::WrenErrorType::Compile => {
            let module_name = if module.is_null() {
                "?"
            } else {
                unsafe { CStr::from_ptr(module) }.to_str().unwrap_or("?")
            };
            log::error!("[{module_name} line {line}] [Error] {msg}");
        }
        ffi::WrenErrorType::Runtime => {
            // Capture the runtime error message for structured error reporting.
            let user_data = unsafe { ffi::wrenGetUserData(vm) };
            if !user_data.is_null() {
                let ud = unsafe { &*(user_data as *const UserData) };
                ud.runtime_errors.lock().unwrap().push(msg.to_string());
            }
            log::error!("[Runtime Error] {msg}");
        }
        ffi::WrenErrorType::StackTrace => {
            let module_name = if module.is_null() {
                "?"
            } else {
                unsafe { CStr::from_ptr(module) }.to_str().unwrap_or("?")
            };
            log::error!("  [{module_name} line {line}] in {msg}");
        }
    }
}

// ── Module resolution trampolines ──────────────────────────────────────

/// C callback for `WrenResolveModuleFn`. Delegates to the Rust closure
/// stored in `UserData`. The returned `*const c_char` is allocated via
/// `CString::into_raw()` and intentionally leaked — the C VM copies it
/// immediately and our version of Wren does not free the original.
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
        Some(resolved) => {
            // Leak the CString — the C VM copies it via wrenNewStringLength
            // and our version of Wren does NOT free the original. The leak
            // is bounded by the number of unique module imports.
            match CString::new(resolved) {
                Ok(c_str) => c_str.into_raw().cast_const(),
                Err(_) => std::ptr::null(),
            }
        }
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
            Ok(c_str) => ffi::WrenLoadModuleResult {
                source: c_str.into_raw().cast_const(),
                on_complete: Some(load_module_complete),
                user_data: std::ptr::null_mut(),
            },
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

/// C callback that replaces the C compiler for imported modules.
///
/// Called by `compileInModule()` when `vm->compileModuleFn` is set.
/// Receives the VM, the already-created C module (with core vars imported),
/// and the module source text. Compiles the source through the Rust
/// `Compiler::compile()` pipeline, serializes the bytecode, constructs the
/// `ObjFn` tree via the shim layer, and returns the root `ObjFn*`.
unsafe extern "C" fn compile_module_trampoline(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    source: *const c_char,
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

    log::debug!(
        "compile_module_trampoline: source_len={} bytes",
        source_str.len()
    );

    // Create a compilation context targeting this C module.
    let ctx = unsafe { CBackendContext::new(vm, c_module) };

    // Compile with the Rust compiler.
    let (instructions, constants, spans, debug_locals, _debug_classes) =
        match Compiler::compile(&ctx, source_str) {
            Ok(result) => result,
            Err(e) => {
                log::error!("Rust compile error in imported module: {e}");
                return std::ptr::null_mut();
            }
        };

    log::debug!(
        "compile_module_trampoline: compile ok, {} instructions, {} constants",
        instructions.len(),
        constants.len()
    );

    // Build the ObjFunction IR.
    let function = ObjFunction {
        arity: 0,
        upvalue_count: 0,
        upvalue_captures: vec![],
        instructions,
        constants,
        name: None,
        source_spans: spans,
        debug_locals,
    };

    // Serialize to C bytecode with correct source line numbers.
    // Using LineTable::new(source_str) ensures shimDebugCurrentLine returns
    // meaningful line numbers for imported modules, enabling breakpoints there.
    let function_pool = ctx.function_pool_inner();
    let serialized = serialize::serialize(
        &function,
        &function_pool,
        &serialize::LineTable::new(source_str),
    );

    // Build the C ObjFn tree.
    let string_pool = ctx.string_pool_inner();
    match unsafe {
        build_c_function_static(
            vm,
            c_module,
            &function,
            &serialized,
            &string_pool,
            &function_pool,
        )
    } {
        Ok(c_fn) => c_fn,
        Err(e) => {
            log::error!("Failed to build C function for imported module: {e}");
            std::ptr::null_mut()
        }
    }
}

/// Build a C `ObjFn` tree from serialized bytecode (free function version).
///
/// This is the same logic as `CWrenVm::build_c_function()` but callable as
/// a standalone function so the compile-module trampoline can use it without
/// requiring a `CWrenVm` reference.
#[allow(clippy::only_used_in_recursion)]
unsafe fn build_c_function_static(
    vm: *mut ffi::WrenVM,
    c_module: *mut ffi::ObjModule,
    function: &ObjFunction,
    serialized: &SerializedFunction,
    string_pool: &crate::pools::StringPool,
    function_pool: &crate::pools::FunctionPool,
) -> Result<*mut ffi::ObjFn> {
    let c_fn = unsafe {
        ffi::shimNewFunction(
            vm,
            c_module,
            serialized.max_slots,
            function.arity as c_int,
            function.upvalue_count as c_int,
        )
    };
    if c_fn.is_null() {
        return Err(CBackendError::NullPointer("shimNewFunction"));
    }

    unsafe { ffi::shimPushRoot(vm, c_fn) };

    // Set debug name.
    if let Some(ref name) = function.name {
        let c_name = CString::new(name.as_str()).unwrap();
        unsafe {
            ffi::shimSetFunctionName(vm, c_fn, c_name.as_ptr(), name.len() as c_int);
        }
    }

    // Add constants.
    for (const_idx, value) in function.constants.iter().enumerate() {
        let is_nested_fn = serialized
            .nested_functions
            .iter()
            .find(|(idx, _, _)| *idx == const_idx as u16);

        if let Some((_idx, nested_serialized, nested_fn)) = is_nested_fn {
            let nested_c_fn = unsafe {
                build_c_function_static(
                    vm,
                    c_module,
                    nested_fn,
                    nested_serialized,
                    string_pool,
                    function_pool,
                )?
            };
            unsafe { ffi::shimAddFnConstant(vm, c_fn, nested_c_fn) };
        } else {
            unsafe { add_constant_to_c_fn_static(vm, c_fn, value, string_pool) };
        }
    }

    // Extra NULL constants for super-call placeholder slots.
    for _ in 0..serialized.extra_null_constants {
        unsafe { ffi::shimAddNullConstant(vm, c_fn) };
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

    // Register per-local debug info keyed by ObjFn* for the debugger.
    #[cfg(feature = "debug")]
    {
        if !serialized.debug_locals.is_empty() {
            debug::register_debug_info(c_fn as usize, serialized.debug_locals.clone());
        }
    }

    unsafe { ffi::shimPopRoot(vm) };
    Ok(c_fn)
}

/// Add a Rust `Value` as a constant in a C function's constant pool (free function version).
unsafe fn add_constant_to_c_fn_static(
    vm: *mut ffi::WrenVM,
    c_fn: *mut ffi::ObjFn,
    value: &Value,
    string_pool: &crate::pools::StringPool,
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

// ── Built-in optional module binding trampolines ───────────────────────

/// C callback for `WrenBindForeignMethodFn`. Routes user-registered
/// foreign methods first, then falls back to built-in optional modules.
unsafe extern "C" fn bind_foreign_method_trampoline(
    vm: *mut ffi::WrenVM,
    module: *const c_char,
    class_name: *const c_char,
    is_static: bool,
    signature: *const c_char,
) -> ffi::WrenForeignMethodFn {
    let module_str = if module.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(module) }.to_str().unwrap_or("")
    };
    let class_str = if class_name.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(class_name) }.to_str().unwrap_or("")
    };
    let sig_str = if signature.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(signature) }.to_str().unwrap_or("")
    };

    // Check user-registered methods first.
    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if !user_data.is_null() {
        let ud = unsafe { &*(user_data as *const UserData) };
        if let Some(ref registry) = ud.method_registry {
            if let Some(method_fn) = registry.bind(module_str, class_str, is_static, sig_str) {
                match register_c_foreign_method(method_fn) {
                    Some((c_fn, idx)) => {
                        ud.registered_method_indices.borrow_mut().push(idx);
                        return Some(c_fn);
                    }
                    None => return None,
                }
            }
        }
    }

    // Fall back to built-in optional modules.
    match module_str {
        "random" => unsafe {
            ffi::wrenRandomBindForeignMethod(vm, class_name, is_static, signature)
        },
        "meta" => unsafe { ffi::wrenMetaBindForeignMethod(vm, class_name, is_static, signature) },
        _ => None,
    }
}

/// C callback for `WrenBindForeignClassFn`. Routes user-registered
/// foreign classes first, then falls back to built-in optional modules.
unsafe extern "C" fn bind_foreign_class_trampoline(
    vm: *mut ffi::WrenVM,
    module: *const c_char,
    class_name: *const c_char,
) -> ffi::WrenForeignClassMethods {
    let module_str = if module.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(module) }.to_str().unwrap_or("")
    };
    let class_str = if class_name.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(class_name) }.to_str().unwrap_or("")
    };

    // Check user-registered classes first.
    let user_data = unsafe { ffi::wrenGetUserData(vm) };
    if !user_data.is_null() {
        let ud = unsafe { &*(user_data as *const UserData) };
        if let Some(ref registry) = ud.class_registry {
            if let Some(class_methods) = registry.bind(module_str, class_str) {
                let Some((allocate_fn, allocate_idx)) =
                    register_c_foreign_method(class_methods.allocate)
                else {
                    return ffi::WrenForeignClassMethods {
                        allocate: None,
                        finalize: None,
                    };
                };
                ud.registered_method_indices.borrow_mut().push(allocate_idx);
                let finalize = class_methods.finalize.and_then(|fin| {
                    let (c_fn, idx) = register_c_finalizer(fin)?;
                    ud.registered_finalizer_indices.borrow_mut().push(idx);
                    Some(c_fn)
                });
                return ffi::WrenForeignClassMethods {
                    allocate: Some(allocate_fn),
                    finalize,
                };
            }
        }
    }

    // Fall back to built-in optional modules.
    match module_str {
        "random" => unsafe { ffi::wrenRandomBindForeignClass(vm, module, class_name) },
        _ => ffi::WrenForeignClassMethods {
            allocate: None,
            finalize: None,
        },
    }
}

// ── Main VM wrapper ────────────────────────────────────────────────────

/// A Wren VM that compiles source code using the Rust frontend and
/// executes the resulting bytecode on the C Wren VM.
pub struct CWrenVm {
    vm: *mut ffi::WrenVM,
    /// Boxed user data kept alive for the lifetime of the VM.
    _user_data: Box<UserData>,
    /// Shared error log — populated by the error callback.
    runtime_errors: Arc<Mutex<Vec<String>>>,
}

impl CWrenVm {
    /// Create a new `CWrenVm` with the given write function for `System.print`.
    ///
    /// The write function receives each piece of text output by the Wren program.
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
        let has_resolve = resolve_fn.is_some();
        let has_load = load_fn.is_some();
        log::debug!(
            "CWrenVm::new_internal: starting (has_load={has_load}, has_resolve={has_resolve})"
        );
        let runtime_errors = Arc::new(Mutex::new(Vec::new()));
        let user_data = Box::new(UserData {
            write_fn: Box::new(write_fn),
            runtime_errors: runtime_errors.clone(),
            resolve_module_fn: resolve_fn,
            load_module_fn: load_fn,
            method_registry,
            class_registry,
            vm_ptr: std::cell::Cell::new(std::ptr::null_mut()),
            registered_method_indices: std::cell::RefCell::new(Vec::new()),
            registered_finalizer_indices: std::cell::RefCell::new(Vec::new()),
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

            // Install the Rust compile callback BEFORE wrenNewVM because the
            // core module is compiled inside wrenNewVM → wrenInitializeCore.
            ffi::shimSetCompileModuleFn(Some(compile_module_trampoline));

            let vm = ffi::wrenNewVM(&raw mut config);
            assert!(!vm.is_null(), "wrenNewVM returned null");
            log::debug!("CWrenVm::new_internal: wrenNewVM returned, initialising core");

            // Store the VM pointer in user data so trampolines can access it.
            let ud_ref = std::ptr::addr_of!(*user_data);
            (*ud_ref).vm_ptr.set(vm);

            // The C VM needs to be initialized with the core module first.
            // We do this by interpreting an empty string, which triggers
            // core module setup without executing any user code.
            let module = CString::new("__init__").unwrap();
            let source = CString::new("").unwrap();
            ffi::wrenInterpret(vm, module.as_ptr(), source.as_ptr());
            log::debug!("CWrenVm::new_internal: core init done");

            Self {
                vm,
                _user_data: user_data,
                runtime_errors,
            }
        }
    }

    /// Compile and execute Wren source code.
    ///
    /// Uses the Rust compiler frontend to produce bytecode, serializes it
    /// to C format, and executes on the C VM.
    pub fn interpret(&mut self, module_name: &str, source: &str) -> Result<()> {
        // 1. Create or get the C module.
        let c_module_name = CString::new(module_name).unwrap();
        let c_module = unsafe { ffi::shimGetOrCreateModule(self.vm, c_module_name.as_ptr()) };
        if c_module.is_null() {
            return Err(CBackendError::NullPointer("shimGetOrCreateModule"));
        }

        // 2. Create a compilation context targeting the C VM.
        let ctx = unsafe { CBackendContext::new(self.vm, c_module) };

        // 3. Compile with the Rust frontend.
        #[allow(unused_variables)]
        let (instructions, constants, spans, debug_locals, debug_classes) =
            Compiler::compile(&ctx, source).map_err(|e| {
                // Preserve structured diagnostics when available.
                if let crate::WrenError::Compile {
                    diagnostics,
                    source: src,
                    ..
                } = e
                {
                    CBackendError::CompileError {
                        message: diagnostics
                            .iter()
                            .map(|d| d.message.clone())
                            .collect::<Vec<_>>()
                            .join("; "),
                        diagnostics,
                        source: src,
                    }
                } else {
                    CBackendError::CompileError {
                        message: format!("{e}"),
                        diagnostics: Vec::new(),
                        source: source.to_string(),
                    }
                }
            })?;

        // 4. Build a temporary ObjFunction for serialization.
        #[cfg(feature = "debug")]
        debug::register_class_fields(debug_classes);

        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions,
            constants,
            name: Some(module_name.to_string()),
            source_spans: spans,
            debug_locals,
        };

        // 5. Serialize to C bytecode with real source line numbers.
        let function_pool = ctx.function_pool_inner();
        let line_table = serialize::LineTable::new(source);
        let serialized = serialize::serialize(&function, &function_pool, &line_table);

        // 6. Load into the C VM and execute.
        let string_pool = ctx.string_pool_inner();
        self.load_and_execute(
            c_module,
            &function,
            &serialized,
            &string_pool,
            &function_pool,
        )
    }

    /// Execute pre-compiled Rust IR on the C VM.
    pub fn interpret_bytecode(
        &mut self,
        module_name: &str,
        instructions: Vec<Instruction>,
        constants: Vec<Value>,
        spans: Vec<Span>,
        string_pool: &crate::pools::StringPool,
        function_pool: &crate::pools::FunctionPool,
    ) -> Result<()> {
        let c_module_name = CString::new(module_name).unwrap();
        let c_module = unsafe { ffi::shimGetOrCreateModule(self.vm, c_module_name.as_ptr()) };
        if c_module.is_null() {
            return Err(CBackendError::NullPointer("shimGetOrCreateModule"));
        }

        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions,
            constants,
            name: Some(module_name.to_string()),
            source_spans: spans,
            debug_locals: Vec::new(),
        };

        let serialized =
            serialize::serialize(&function, function_pool, &serialize::LineTable::empty());
        self.load_and_execute(c_module, &function, &serialized, string_pool, function_pool)
    }

    /// Load serialized bytecode into the C VM and execute it.
    fn load_and_execute(
        &mut self,
        c_module: *mut ffi::ObjModule,
        function: &ObjFunction,
        serialized: &SerializedFunction,
        string_pool: &crate::pools::StringPool,
        function_pool: &crate::pools::FunctionPool,
    ) -> Result<()> {
        unsafe {
            let c_fn =
                self.build_c_function(c_module, function, serialized, string_pool, function_pool)?;

            let result = ffi::shimRunClosure(self.vm, c_fn);

            match result {
                WrenInterpretResult::Success => Ok(()),
                WrenInterpretResult::CompileError => Err(CBackendError::CompileError {
                    message: "C VM compile error".into(),
                    diagnostics: Vec::new(),
                    source: String::new(),
                }),
                WrenInterpretResult::RuntimeError => {
                    let msg = self
                        .runtime_errors
                        .lock()
                        .unwrap()
                        .last()
                        .cloned()
                        .unwrap_or_else(|| "unknown runtime error".to_string());
                    Err(CBackendError::RuntimeError(msg))
                }
            }
        }
    }

    /// Attach a debugger hook to this VM's thread. Call before `interpret`.
    #[cfg(feature = "debug")]
    pub fn attach_debugger(&mut self, hook: debug::DebugHook) {
        debug::install(hook);
    }

    /// Detach the debugger, signalling termination to the controller.
    #[cfg(feature = "debug")]
    pub fn detach_debugger(&mut self) {
        debug::uninstall();
    }

    /// Recursively build C `ObjFn` objects from serialized bytecode.
    ///
    /// # Safety
    /// Caller ensures `c_module` is valid.
    unsafe fn build_c_function(
        &self,
        c_module: *mut ffi::ObjModule,
        function: &ObjFunction,
        serialized: &SerializedFunction,
        string_pool: &crate::pools::StringPool,
        function_pool: &crate::pools::FunctionPool,
    ) -> Result<*mut ffi::ObjFn> {
        unsafe {
            build_c_function_static(
                self.vm,
                c_module,
                function,
                serialized,
                string_pool,
                function_pool,
            )
        }
    }
}

// ── WrenSlotApi implementation for CWrenVm ─────────────────────────────

// The handle-taking methods cannot be `unsafe fn`: their signatures come from
// the trait. The contract for the `WrenHandle` pointers they dereference is
// documented on `WrenSlotApi` itself.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
impl WrenSlotApi for CWrenVm {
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
            return Err(crate::error::WrenError::Foreign(
                "null string in slot".to_string(),
            ));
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
        // Safe here: `CWrenVm` is the host handle, so callers invoke this from
        // top-level context (no foreign-method frames active). See the trait
        // doc on `WrenSlotApi::call` for the reentrancy constraint.
        match unsafe { ffi::wrenCall(self.vm, method) } {
            WrenInterpretResult::Success => Ok(()),
            WrenInterpretResult::CompileError => Err(crate::error::WrenError::Foreign(
                "wrenCall: compile error".to_string(),
            )),
            WrenInterpretResult::RuntimeError => {
                let msg = self
                    .runtime_errors
                    .lock()
                    .unwrap()
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "wrenCall: runtime error".to_string());
                Err(crate::error::WrenError::Foreign(msg))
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

impl Drop for CWrenVm {
    fn drop(&mut self) {
        // Collect owned indices before freeing the VM.
        let method_indices: Vec<usize> = self._user_data.registered_method_indices.borrow().clone();
        let finalizer_indices: Vec<usize> = self
            ._user_data
            .registered_finalizer_indices
            .borrow()
            .clone();

        // Free the C VM first — no trampolines will fire after this point.
        if !self.vm.is_null() {
            unsafe {
                ffi::wrenFreeVM(self.vm);
            }
            self.vm = std::ptr::null_mut();
        }

        // Return trampoline slots to the free-lists so they can be reused
        // by subsequent VMs created on the same thread.
        release_vm_slots(method_indices, finalizer_indices);
    }
}
