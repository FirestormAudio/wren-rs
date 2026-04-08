//! Go-to-definition provider.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::SymbolIndex;

use crate::symbols::span_to_range;

/// Find the definition location for the symbol at `offset`.
pub fn goto_definition(
    index: &SymbolIndex,
    offset: usize,
    uri: &Url,
    source: &str,
) -> Option<GotoDefinitionResponse> {
    // If we're on a definition itself, nothing to jump to.
    if index.definition_at(offset).is_some() {
        return None;
    }

    // Check if cursor is on a reference
    let sym_ref = index.reference_at(offset)?;

    // Find the definition
    let def = index.find_definition(&sym_ref.name)?;

    let range = span_to_range(def.name_span, source);
    Some(GotoDefinitionResponse::Scalar(Location {
        uri: uri.clone(),
        range,
    }))
}
