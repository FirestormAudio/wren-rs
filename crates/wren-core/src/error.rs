//! Error types.

use core::fmt;

use wren_syntax::ast::Diagnostic;

/// Anything that can go wrong when using Wren from Rust.
#[derive(Debug, Clone)]
pub enum WrenError {
    /// The source code does not compile. Nothing was executed.
    Compile(CompileError),
    /// The script failed while running.
    Runtime(RuntimeError),
    /// A foreign method failed, or the slot API was used incorrectly.
    Foreign(String),
    /// The module name contains a NUL byte, which the C VM cannot represent.
    InvalidModuleName(String),
}

/// Why a module does not compile.
#[derive(Debug, Clone)]
pub struct CompileError {
    /// The module's name.
    pub module: String,
    /// The module's source code, which the diagnostics refer to.
    pub source: String,
    /// What is wrong, and where.
    pub diagnostics: Vec<Diagnostic>,
}

impl CompileError {
    /// The 1-based line on which `diagnostic` starts.
    pub fn line(&self, diagnostic: &Diagnostic) -> usize {
        diagnostic.span.start_line_col(&self.source).0
    }
}

/// An error that no fiber caught.
#[derive(Debug, Clone, Default)]
pub struct RuntimeError {
    /// The error message.
    pub message: String,
    /// The calls that led to the error, innermost first.
    pub trace: Vec<StackFrame>,
    /// Errors in modules that failed to compile while the script was running,
    /// which is the usual cause when an import fails.
    pub compile_errors: Vec<CompileError>,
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

impl fmt::Display for WrenError {
    #[cold]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compile(error) => error.fmt(f),
            Self::Runtime(error) => error.fmt(f),
            Self::Foreign(message) => write!(f, "Foreign error: {message}"),
            Self::InvalidModuleName(name) => write!(f, "Invalid module name: {name:?}"),
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            let line = self.line(diagnostic);
            write!(
                f,
                "[{} line {line}] Error: {}",
                self.module, diagnostic.message
            )?;
        }
        Ok(())
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for error in &self.compile_errors {
            writeln!(f, "{error}")?;
        }
        f.write_str(&self.message)?;
        for frame in &self.trace {
            write!(f, "\n{frame}")?;
        }
        Ok(())
    }
}

impl fmt::Display for StackFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            module,
            line,
            function,
        } = self;
        write!(f, "[{module} line {line}] in {function}")
    }
}

impl std::error::Error for WrenError {}
impl std::error::Error for CompileError {}
impl std::error::Error for RuntimeError {}

/// Result type for Wren operations
pub type WrenResult<T> = Result<T, WrenError>;

impl From<CompileError> for WrenError {
    fn from(error: CompileError) -> Self {
        Self::Compile(error)
    }
}

impl From<RuntimeError> for WrenError {
    fn from(error: RuntimeError) -> Self {
        Self::Runtime(error)
    }
}

/// Lets foreign methods use `?` on a `Result<T, String>`.
impl From<String> for WrenError {
    #[cold]
    fn from(message: String) -> Self {
        Self::Foreign(message)
    }
}

/// Lets foreign methods use `?` on a `Result<T, &str>`.
impl From<&str> for WrenError {
    #[cold]
    fn from(message: &str) -> Self {
        Self::Foreign(String::from(message))
    }
}
