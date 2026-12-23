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
    let Some(symbol) = index.symbol_at(offset) else {
        return Vec::new();
    };
    let occurrences = index.occurrences(&symbol).into_iter();
    occurrences
        .map(|occurrence| DocumentHighlight {
            range: span_to_range(occurrence.span, source),
            kind: Some(match occurrence.ref_kind {
                Some(RefKind::Read) => DocumentHighlightKind::READ,
                Some(RefKind::Write) | None => DocumentHighlightKind::WRITE,
            }),
        })
        .collect()
}
