//! Compilation context trait — defines what the compiler needs from its host.
//!
//! By depending on this trait rather than on the VM directly, the compiler
//! can be tested with mock implementations and could potentially support
//! ahead-of-time compilation in the future.

use crate::objects::ForeignMethodFn;
use crate::pools::{FunctionPool, StringPool};
use crate::value::Value;

/// The interface the compiler requires from the host environment.
///
/// Each method corresponds to an operation
/// the compiler performs during a single-pass compile.
pub trait CompilationContext {
    // ── String / function pools ────────────────────────────────────────

    /// Create a new interned `Value::String` from a `&str`.
    fn new_string(&self, s: &str) -> Value;

    /// Create a new interned `Value::String` from raw bytes.
    fn new_string_from_bytes(&self, bytes: Vec<u8>) -> Value;

    /// Access the string pool (for reading string content by [`StringId`]).
    fn string_pool(&self) -> &StringPool;

    /// Access the function pool (for reading function data by [`FunctionId`]).
    fn function_pool(&self) -> &FunctionPool;

    /// Store a compiled function and return a `Value::Function`.
    fn store_function(&self, function: crate::objects::ObjFunction) -> Value;

    // ── Symbol / method table ──────────────────────────────────────────

    /// Intern a method name and return its symbol index.
    fn intern_method(&self, name: &str) -> u32;

    // ── Module variable registry ───────────────────────────────────────

    /// Find a module-level variable by name, returning its index if it exists.
    fn find_module_variable(&self, name: &str) -> Option<usize>;

    /// Return the current count of module-level variables.
    fn module_variable_count(&self) -> usize;

    /// Define a new module-level variable, returning its index.
    fn define_module_variable(&self, name: &str) -> usize;

    /// Initialize module variable storage to hold at least `count` entries.
    fn init_module_variables(&self, count: usize);

    /// Return the name of the current module being compiled.
    fn current_module_name(&self) -> Option<String>;

    // ── Foreign method support ─────────────────────────────────────────

    /// Resolve a foreign method binding.
    ///
    /// Returns the foreign method implementation if the host has one registered
    /// for the given module/class/signature combination.
    fn resolve_foreign_method(
        &self,
        module: &str,
        class: &str,
        is_static: bool,
        signature: &str,
    ) -> Option<ForeignMethodFn>;

    /// Register a resolved foreign method implementation.
    fn register_foreign_method(
        &self,
        module: &str,
        class: &str,
        is_static: bool,
        signature: &str,
        function: ForeignMethodFn,
    );
}
