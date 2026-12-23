//! Static analyzer for the Wren programming language.
//!
//! Provides lint-style analysis passes that operate on the AST produced by
//! `wren-syntax`. Does **not** depend on the Wren VM or runtime.
//!
//! # Usage
//!
//! ```rust
//! use wren_analyzer::analyze;
//!
//! let diagnostics = analyze("var x = 1\nvar x = 2\n");
//! for d in &diagnostics {
//!     println!("{}", d);
//! }
//! ```

#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;

pub mod index;
mod rules;

pub use index::SymbolIndex;
pub use rules::{analyze, analyze_parsed};
pub use wren_syntax::ast::Severity;

use alloc::string::String;
use wren_syntax::span::Span;

/// The classes that every module can use without importing them.
pub const CORE_CLASSES: [&str; 23] = [
    "Bool",
    "Class",
    "ClassAttributes",
    "Fiber",
    "Fn",
    "List",
    "Map",
    "MapEntry",
    "MapKeySequence",
    "MapSequence",
    "MapValueSequence",
    "Null",
    "Num",
    "Object",
    "Range",
    "Sequence",
    "SkipSequence",
    "String",
    "StringByteSequence",
    "StringCodePointSequence",
    "System",
    "TakeSequence",
    "WhereSequence",
];

/// A diagnostic message from the analyzer.
#[derive(Debug, Clone)]
pub struct AnalyzerDiagnostic {
    pub message: String,
    pub span: Span,
    pub severity: Severity,
    /// Optional related location (e.g., "defined here").
    pub related: Option<RelatedInfo>,
}

/// Additional context linked to a diagnostic.
#[derive(Debug, Clone)]
pub struct RelatedInfo {
    pub message: String,
    pub span: Span,
}

impl core::fmt::Display for AnalyzerDiagnostic {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
            Severity::Hint => "hint",
        };
        write!(
            f,
            "[{}:{}] {}: {}",
            self.span.start, self.span.end, sev, self.message
        )
    }
}

/// Compiles and runs the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
