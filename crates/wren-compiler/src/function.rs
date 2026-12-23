//! Function object — compiled bytecode and metadata.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use wren_syntax::span::Span;

use crate::value::Value;
use crate::Instruction;

/// Describes how a closure captures an upvalue
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpvalueCapture {
    /// Captures a local variable from the immediately enclosing function
    Local(u8),
    /// Captures an upvalue from a more distant enclosing scope
    Upvalue(u8),
}

/// A compiled function.
#[derive(Clone, Default)]
pub struct ObjFunction {
    /// Number of parameters, not counting the receiver.
    pub arity: usize,

    /// The variables this function closes over.
    pub upvalue_captures: Vec<UpvalueCapture>,

    /// Bytecode instructions
    pub instructions: Vec<Instruction>,

    /// Constant pool
    pub constants: Vec<Value>,

    /// Name shown in stack traces.
    pub name: String,

    /// Where the source of each instruction ends, which decides its line. As in
    /// upstream, that is the last line of a call that spans several.
    pub source_spans: Vec<Span>,

    /// Per-local debug info (empty unless compiled under an attached debugger).
    pub debug_locals: Vec<crate::types::DebugLocal>,

    /// The names of the variables in `upvalue_captures` (also only then).
    pub debug_upvalues: Vec<String>,

    /// The most stack slots in use at any time, including the receiver.
    pub max_slots: i32,

    /// Encoded size of `instructions` in bytes.
    pub code_size: usize,
}

impl fmt::Debug for ObjFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ObjFunction({}, arity={}, upvalues={})",
            self.name,
            self.arity,
            self.upvalue_captures.len()
        )
    }
}
