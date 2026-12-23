//! Standalone parser and AST for the Wren programming language.
//!
//! This crate provides a lexer, AST, parser, and visitor for Wren source code.
//! It is intentionally standalone — no dependency on `wren-core`, no VM, no GC.
//!
//! # Example
//!
//! ```
//! use wren_syntax::parse;
//!
//! let result = parse("System.print(\"Hello!\")");
//! assert!(result.diagnostics.is_empty());
//! ```

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub mod ast;
pub mod lexer;
pub mod modules;
pub mod parser;
pub mod span;
pub mod visitor;

pub use ast::*;
pub use lexer::{Lexer, Token, TokenType};
pub use parser::{parse, ParseResult};
pub use span::{Span, Spanned};
pub use visitor::SyntaxVisitor;

// Re-export diagnostic types for convenience
pub use ast::{Diagnostic, Label, Severity, Suggestion};

/// Compiles and runs the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
