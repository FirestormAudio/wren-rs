//! Errors.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wren_compiler::CompileError;

/// Why a script failed.
#[derive(Debug, Clone)]
pub enum Error {
    /// The source code does not compile. Nothing was executed.
    Compile(CompileError),
    /// The script failed while running.
    Runtime(RuntimeError),
}

/// An error that the script did not catch.
#[derive(Debug, Clone, Default)]
pub struct RuntimeError {
    /// The error message.
    pub message: String,
    /// The calls that led to the error, innermost first. If there are more than 256,
    /// these are the first and the last 128 of them.
    pub trace: Vec<StackFrame>,
    /// How many calls are missing in the middle of the trace.
    pub omitted: usize,
}

/// How many calls there are at each end of a trace that is not complete.
pub(crate) const TRACE_END: usize = 128;

/// A function call in a [`RuntimeError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// The module the function is in.
    pub module: String,
    /// The 1-based line being executed.
    pub line: u32,
    /// The function's name, or `(script)` for top-level code.
    pub function: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(error) => error.fmt(f),
            Self::Runtime(error) => error.fmt(f),
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        for (index, frame) in self.trace.iter().enumerate() {
            if index == TRACE_END && self.omitted > 0 {
                write!(f, "\n... {} more calls", self.omitted)?;
            }
            let StackFrame {
                module,
                line,
                function,
            } = frame;
            write!(f, "\n[{module} line {line}] in {function}")?;
        }
        Ok(())
    }
}

impl core::error::Error for Error {}
impl core::error::Error for RuntimeError {}
