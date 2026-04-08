//! Find references provider.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::SymbolIndex;

use crate::symbols::span_to_range;

/// Find all references to the symbol at `offset`.
pub fn find_references(
    index: &SymbolIndex,
    offset: usize,
    uri: &Url,
    source: &str,
    include_declaration: bool,
) -> Vec<Location> {
    let name = if let Some(def) = index.definition_at(offset) {
        def.name.clone()
    } else if let Some(sym_ref) = index.reference_at(offset) {
        sym_ref.name.clone()
    } else {
        return Vec::new();
    };

    let mut locations = Vec::new();

    // Include definitions if requested
    if include_declaration {
        for def in index.find_definitions(&name) {
            locations.push(Location {
                uri: uri.clone(),
                range: span_to_range(def.name_span, source),
            });
        }
    }

    // All references
    for r in index.find_references(&name) {
        locations.push(Location {
            uri: uri.clone(),
            range: span_to_range(r.span, source),
        });
    }

    locations
}
