//! # Wren Core
//!
//! Compiler, VM, and shared types for the Wren programming language.
//!
//! This crate provides the compiler that translates Wren source code into
//! bytecode, plus the C-backed VM that executes it.
//!
//! ## Architecture
//!
//! `wren-core` contains both the Rust compiler frontend and the C VM
//! backend.  The `vm` module serialises the Rust compiler's bytecode
//! and hands it to the C Wren interpreter for execution.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

// Public modules
pub mod compiler;
pub mod error;
pub mod foreign;
pub mod objects;
pub mod pools;
pub mod value;
pub mod vm;

// ── Public re-exports ───────────────────────────────────────────────────

// Compiler
pub use compiler::{CompilationContext, Compiler, Instruction};

// Error handling
pub use error::{CompileError, RuntimeError, StackFrame, WrenError, WrenResult};

// Values + pool indices
pub use value::{FunctionId, StringId, Value};

// Constant pools
pub use pools::{FunctionPool, StringPool};

// Foreign method support
pub use foreign::{
    foreign_ptr, new_foreign, Finalizer, ForeignClassMethods, ForeignClassRegistry,
    ForeignMethodRegistry, FromSlot, ToSlot, TypedSlot, WrenForeign, WrenSlotApi, WrenType,
};
pub use objects::{FinalizerFn, ForeignMethodFn};

// Module names
pub use wren_syntax::modules;

// VM
pub use vm::CWrenVm;

/// Wren VM version major number
pub const VERSION_MAJOR: u32 = 0;

/// Wren VM version minor number
pub const VERSION_MINOR: u32 = 4;

/// Wren VM version patch number
pub const VERSION_PATCH: u32 = 0;

/// Wren VM version string
pub const VERSION_STRING: &str = "0.4.0";
