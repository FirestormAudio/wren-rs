//! Wren Language Server Protocol implementation.
//!
//! Provides IDE features for Wren via the Language Server Protocol:
//! - Diagnostics (parse errors + analyzer warnings)
//! - Document symbols (outline)
//! - Go to definition (within file + cross-file imports)
//! - Find references
//! - Rename
//! - Hover information
//! - Completion
//! - Signature help
//! - Semantic tokens
//! - Formatting
//! - Code actions (quick fixes)
//! - Document highlights
//! - Folding ranges
//! - Document links (clickable imports)
//! - Inlay hints (parameter names at call sites)
//! - Selection range (smart expand/shrink selection)
//! - Workspace symbols (Ctrl+T picker)
//! - Code lens (reference counts)
//! - On-type formatting (auto-indent)
//! - Call hierarchy (incoming/outgoing calls)
//! - Go to implementation (subclasses, method implementations)
//! - Watched files (auto-index .wren files on disk changes)

mod actions;
mod builtins;
mod call_hierarchy;
mod code_lens;
mod completion;
mod definition;
mod document;
mod document_links;
mod folding;
mod formatter;
mod highlights;
mod hover;
mod implementation;
mod imports;
mod inlay_hints;
mod on_type_format;
mod program;
mod references;
mod rename;
mod selection_range;
mod semantic_tokens;
mod server;
mod signature_help;
mod symbols;
mod workspace_symbols;

pub use server::WrenLanguageServer;
