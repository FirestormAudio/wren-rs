//! Compile errors.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use wren_syntax::ast::Diagnostic;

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

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let newlines: Vec<_> = self.source.match_indices('\n').map(|(at, _)| at).collect();
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            let start = diagnostic.span.start;
            let line = newlines.partition_point(|&at| at < start) + 1;
            write!(
                f,
                "[{} line {line}] Error: {}",
                self.module, diagnostic.message
            )?;
        }
        Ok(())
    }
}

impl core::error::Error for CompileError {}
