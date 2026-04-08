//! Compilation context for the C backend.
//!
//! Implements `wren_core::compiler::CompilationContext` so the Rust compiler
//! can be used to compile source code that will then be serialized and
//! executed on the C Wren VM.
//!
//! During compilation the context needs to:
//! - Intern strings and store functions in constant pools
//! - Intern method names (forwarded to the C VM's symbol table)
//! - Manage module variables (forwarded to the C VM's module)
//! - Resolve foreign methods

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CString;

use crate::compiler::CompilationContext;
use crate::objects::ForeignMethodFn;
use crate::pools::{FunctionPool, StringPool};
use crate::value::Value;

use super::ffi;

/// A `CompilationContext` backed by a C Wren VM instance.
///
/// This bridges the Rust compiler's needs with the C VM's state,
/// forwarding method interning and module variable registration
/// to the C side while keeping Rust-side values for the constant pool.
pub struct CBackendContext {
    vm: *mut ffi::WrenVM,
    module: *mut ffi::ObjModule,

    // ── Rust-side compilation state ────────────────────────────────
    /// Method symbol cache: name → symbol index.
    method_symbols: RefCell<HashMap<String, u32>>,

    /// Module variable names → indices.
    module_variables: RefCell<Vec<String>>,

    /// Interned string constants.
    strings: RefCell<StringPool>,

    /// Compiled function bodies.
    functions: RefCell<FunctionPool>,
}

// SAFETY: The C VM pointer is only accessed from a single thread.
// RefCell provides interior mutability; the C callbacks are all invoked
// on the same thread as the VM.
unsafe impl Send for CBackendContext {}
unsafe impl Sync for CBackendContext {}

impl CBackendContext {
    /// Create a new compilation context targeting the given C VM and module.
    ///
    /// # Safety
    /// `vm` and `module` must be valid pointers to a live C Wren VM and module.
    pub unsafe fn new(vm: *mut ffi::WrenVM, module: *mut ffi::ObjModule) -> Self {
        Self {
            vm,
            module,
            method_symbols: RefCell::new(HashMap::new()),
            module_variables: RefCell::new(Vec::new()),
            strings: RefCell::new(StringPool::new()),
            functions: RefCell::new(FunctionPool::new()),
        }
    }

    /// Get direct access to the string pool (for post-compilation use by the serializer/VM).
    pub fn string_pool_inner(&self) -> std::cell::Ref<'_, StringPool> {
        self.strings.borrow()
    }

    /// Get direct access to the function pool (for post-compilation use by the serializer/VM).
    pub fn function_pool_inner(&self) -> std::cell::Ref<'_, FunctionPool> {
        self.functions.borrow()
    }
}

impl CompilationContext for CBackendContext {
    fn new_string(&self, s: &str) -> Value {
        self.strings.borrow_mut().intern_value(s)
    }

    fn new_string_from_bytes(&self, bytes: Vec<u8>) -> Value {
        self.strings.borrow_mut().intern_bytes_value(bytes)
    }

    fn string_pool(&self) -> &StringPool {
        // SAFETY: No mutable borrow is alive when this is called — the trait is
        // only used to read constants after compilation has finished producing
        // them.  The reference is valid for the lifetime of the context.
        unsafe { &*self.strings.as_ptr() }
    }

    fn function_pool(&self) -> &FunctionPool {
        unsafe { &*self.functions.as_ptr() }
    }

    fn store_function(&self, function: crate::objects::ObjFunction) -> Value {
        let id = self.functions.borrow_mut().store(function);
        Value::Function(id)
    }

    fn intern_method(&self, name: &str) -> u32 {
        let mut cache = self.method_symbols.borrow_mut();
        if let Some(&idx) = cache.get(name) {
            return idx;
        }

        let c_name = CString::new(name).unwrap();
        let idx = unsafe {
            ffi::shimEnsureMethodSymbol(self.vm, c_name.as_ptr(), name.len() as std::os::raw::c_int)
        };
        let idx = idx as u32;
        cache.insert(name.to_string(), idx);
        idx
    }

    fn find_module_variable(&self, name: &str) -> Option<usize> {
        {
            let vars = self.module_variables.borrow();
            if let Some(pos) = vars.iter().position(|v| v == name) {
                return Some(pos);
            }
        }

        let c_name = CString::new(name).unwrap();
        let idx = unsafe {
            ffi::shimFindVariable(
                self.vm,
                self.module,
                c_name.as_ptr(),
                name.len() as std::os::raw::c_int,
            )
        };
        if idx >= 0 {
            Some(idx as usize)
        } else {
            None
        }
    }

    fn module_variable_count(&self) -> usize {
        unsafe { ffi::shimModuleVariableCount(self.module) as usize }
    }

    fn define_module_variable(&self, name: &str) -> usize {
        let mut vars = self.module_variables.borrow_mut();
        if let Some(idx) = vars.iter().position(|v| v == name) {
            return idx;
        }

        let c_name = CString::new(name).unwrap();
        let idx = unsafe {
            ffi::shimDefineVariable(
                self.vm,
                self.module,
                c_name.as_ptr(),
                name.len() as std::os::raw::c_int,
            )
        };

        let idx = idx as usize;
        if vars.len() <= idx {
            vars.resize(idx + 1, String::new());
        }
        vars[idx] = name.to_string();
        idx
    }

    fn init_module_variables(&self, count: usize) {
        let mut vars = self.module_variables.borrow_mut();
        if vars.len() < count {
            vars.resize(count, String::new());
        }
    }

    fn current_module_name(&self) -> Option<String> {
        None
    }

    fn resolve_foreign_method(
        &self,
        _module: &str,
        _class: &str,
        _is_static: bool,
        _signature: &str,
    ) -> Option<ForeignMethodFn> {
        None
    }

    fn register_foreign_method(
        &self,
        _module: &str,
        _class: &str,
        _is_static: bool,
        _signature: &str,
        _function: ForeignMethodFn,
    ) {
    }
}
