//! Document highlight provider — highlights all occurrences of a symbol.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{RefKind, SymbolIndex};

use crate::symbols::span_to_range;

/// Highlight all occurrences of the symbol at `offset`.
pub fn document_highlights(
    index: &SymbolIndex,
    offset: usize,
    source: &str,
) -> Vec<DocumentHighlight> {
    // Determine the symbol name under cursor
    let name = if let Some(def) = index.definition_at(offset) {
        def.name.clone()
    } else if let Some(sym_ref) = index.reference_at(offset) {
        sym_ref.name.clone()
    } else {
        return Vec::new();
    };

    let mut highlights = Vec::new();

    // Highlight definitions
    for def in index.find_definitions(&name) {
        highlights.push(DocumentHighlight {
            range: span_to_range(def.name_span, source),
            kind: Some(DocumentHighlightKind::WRITE),
        });
    }

    // Highlight references
    for r in index.find_references(&name) {
        let kind = match r.ref_kind {
            RefKind::Write => DocumentHighlightKind::WRITE,
            RefKind::Read => DocumentHighlightKind::READ,
        };
        highlights.push(DocumentHighlight {
            range: span_to_range(r.span, source),
            kind: Some(kind),
        });
    }

    highlights
}
