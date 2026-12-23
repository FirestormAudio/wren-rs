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
    /// The calls that led to the error, innermost first.
    pub trace: Vec<StackFrame>,
}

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
        for frame in &self.trace {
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
