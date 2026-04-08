//! Rename provider.

use std::collections::HashMap;

use tower_lsp::lsp_types::*;
use wren_analyzer::index::SymbolIndex;

use crate::symbols::span_to_range;

/// Prepare rename — check if the symbol at `offset` can be renamed and return
/// the range of the identifier.
pub fn prepare_rename(
    index: &SymbolIndex,
    offset: usize,
    source: &str,
) -> Option<PrepareRenameResponse> {
    if let Some(def) = index.definition_at(offset) {
        let range = span_to_range(def.name_span, source);
        return Some(PrepareRenameResponse::Range(range));
    }
    if let Some(sym_ref) = index.reference_at(offset) {
        // Make sure the definition exists
        if index.find_definition(&sym_ref.name).is_some() {
            let range = span_to_range(sym_ref.span, source);
            return Some(PrepareRenameResponse::Range(range));
        }
    }
    None
}

/// Compute the rename edits for all occurrences of the symbol at `offset`.
pub fn rename(
    index: &SymbolIndex,
    offset: usize,
    new_name: &str,
    uri: &Url,
    source: &str,
) -> Option<WorkspaceEdit> {
    let name = if let Some(def) = index.definition_at(offset) {
        def.name.clone()
    } else if let Some(sym_ref) = index.reference_at(offset) {
        sym_ref.name.clone()
    } else {
        return None;
    };

    let mut edits = Vec::new();

    // Rename definitions
    for def in index.find_definitions(&name) {
        edits.push(TextEdit {
            range: span_to_range(def.name_span, source),
            new_text: new_name.to_string(),
        });
    }

    // Rename references
    for r in index.find_references(&name) {
        edits.push(TextEdit {
            range: span_to_range(r.span, source),
            new_text: new_name.to_string(),
        });
    }

    if edits.is_empty() {
        return None;
    }

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), edits);
    Some(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}
