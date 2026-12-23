//! Errors.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wren_compiler::CompileError;

/// Why a script or a call failed.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Error {
    /// The source code does not compile. Nothing was executed.
    Compile(CompileError),
    /// The script failed while running.
    Runtime(RuntimeError),
    /// A function that Rust called suspended its fiber instead of returning.
    Yielded,
    /// Rust code failed, or was not used as it has to be.
    Foreign(String),
}

/// An error with this message.
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Foreign(message)
    }
}

/// An error with this message.
impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::Foreign(message.into())
    }
}

/// `Ok`, or an [`Error`].
pub type WrenResult<T> = Result<T, Error>;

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
            Self::Yielded => f.write_str("The function yielded instead of returning."),
            Self::Foreign(message) => f.write_str(message),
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
