//! Error types for Wren VM
//!
//! This module provides no_std compatible error types for the Wren VM.

use core::fmt;

use wren_syntax::ast::Diagnostic;

/// Errors that can occur in the Wren VM
#[derive(Debug)]
pub enum WrenError {
    /// Compilation error
    Compile {
        /// Structured diagnostics with span information
        diagnostics: Vec<Diagnostic>,
        /// The source text that was compiled
        source: String,
        /// The module name
        module: String,
    },

    /// Runtime error
    Runtime {
        /// Error message
        message: String,
    },

    /// Foreign function error
    Foreign(String),
}

impl fmt::Display for WrenError {
    #[cold]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WrenError::Compile {
                diagnostics,
                module,
                ..
            } => {
                for diag in diagnostics {
                    let line = i32::from(!(diag.span.start == 0 && diag.span.end == 0));
                    writeln!(f, "[{} line {}] Error: {}", module, line, diag.message)?;
                }
                Ok(())
            }
            WrenError::Runtime { message } => {
                writeln!(f, "{message}")
            }
            WrenError::Foreign(msg) => write!(f, "Foreign error: {msg}"),
        }
    }
}
impl std::error::Error for WrenError {}
/// Result type for Wren operations
pub type WrenResult<T> = Result<T, WrenError>;

// ── Ergonomic conversions ───────────────────────────────────────────────

/// Convert a `String` into a `WrenError::Foreign`.
///
/// This allows using `?` on functions returning `Result<T, String>` inside
/// foreign methods that return `WrenResult<T>`.
impl From<String> for WrenError {
    #[cold]
    fn from(message: String) -> Self {
        WrenError::Foreign(message)
    }
}

/// Convert a `&str` into a `WrenError::Foreign`.
impl From<&str> for WrenError {
    #[cold]
    fn from(message: &str) -> Self {
        WrenError::Foreign(String::from(message))
    }
}
