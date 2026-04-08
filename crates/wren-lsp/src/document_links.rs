//! Document link provider — makes import module strings clickable.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::SymbolIndex;

use crate::imports;
use crate::symbols::span_to_range;

/// Generate document links for import statements.
pub fn document_links(
    index: &SymbolIndex,
    source: &str,
    uri: &Url,
    workspace_roots: &[Url],
) -> Vec<DocumentLink> {
    let mut links = Vec::new();

    for imp in &index.imports {
        // Try to resolve the module to a file
        if let Some(target) = imports::resolve_module(&imp.module_name, uri, workspace_roots) {
            links.push(DocumentLink {
                range: span_to_range(imp.module_span, source),
                target: Some(target),
                tooltip: Some(format!("Open module \"{}\"", imp.module_name)),
                data: None,
            });
        } else {
            // Still provide a link range, but no target — editor will show it
            // as unresolved
            links.push(DocumentLink {
                range: span_to_range(imp.module_span, source),
                target: None,
                tooltip: Some(format!(
                    "Module \"{}\" could not be resolved",
                    imp.module_name
                )),
                data: None,
            });
        }
    }

    links
}
