//! Function object — compiled bytecode and metadata.

use core::fmt;
use wren_syntax::span::Span;

use crate::compiler::Instruction;
use crate::value::Value;

/// Describes how a closure captures an upvalue
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpvalueCapture {
    /// Captures a local variable from the immediately enclosing function
    Local(u8),
    /// Captures an upvalue from a more distant enclosing scope
    Upvalue(u8),
}

/// Function object - compiled bytecode and metadata
///
/// Functions are compiled Wren code that can be called.
/// They contain the bytecode, constants, and debug information.
#[derive(Clone)]
pub struct ObjFunction {
    /// Number of parameters (including `this` for methods)
    pub arity: usize,

    /// Number of upvalues this function closes over
    pub upvalue_count: usize,

    /// Upvalue capture information for each upvalue this function closes over
    /// Length should match upvalue_count
    pub upvalue_captures: Vec<UpvalueCapture>,

    /// Bytecode instructions
    pub instructions: Vec<Instruction>,

    /// Constant pool
    pub constants: Vec<Value>,

    /// Function name (for debugging/errors)
    pub name: Option<String>,

    /// Source spans for each bytecode instruction (for stack traces)
    /// source_spans[i] is the source span for bytecode[i]
    pub source_spans: Vec<Span>,

    /// Per-local debug info (empty unless compiled under an attached debugger).
    pub debug_locals: Vec<crate::compiler::types::DebugLocal>,
}

impl ObjFunction {
    /// Create a new function
    pub fn new() -> Self {
        Self {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: Vec::new(),
            instructions: Vec::new(),
            constants: Vec::new(),
            name: None,
            source_spans: Vec::new(),
            debug_locals: Vec::new(),
        }
    }

    /// Create a named function
    pub fn with_name(name: String) -> Self {
        Self {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: Vec::new(),
            instructions: Vec::new(),
            constants: Vec::new(),
            name: Some(name),
            source_spans: Vec::new(),
            debug_locals: Vec::new(),
        }
    }
}

impl Default for ObjFunction {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for ObjFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ObjFunction({}, arity={}, upvalues={})",
            self.name.as_deref().unwrap_or("<anonymous>"),
            self.arity,
            self.upvalue_count
        )
    }
}
