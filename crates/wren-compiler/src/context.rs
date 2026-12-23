//! Compilation context trait — defines what the compiler needs from its host.
//!
//! By depending on this trait rather than on the VM directly, the compiler
//! can be tested with mock implementations and could potentially support
//! ahead-of-time compilation in the future.

use crate::value::Value;
use alloc::string::String;
use alloc::vec::Vec;
use wren_syntax::parser::Limits;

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

    /// Store a compiled function and return a `Value::Function`.
    fn store_function(&self, function: crate::function::ObjFunction) -> Value;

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
    fn module_name(&self) -> String;

    /// Whether to describe local variables and fields for a debugger.
    fn records_debug_info(&self) -> bool {
        false
    }

    /// How deep the source code may nest, in the unit of [`Limits::nesting`], which
    /// also says how much stack that takes.
    fn max_nesting(&self) -> usize {
        Limits::default().nesting
    }
}
