//! Workspace symbols — fuzzy-search symbols across all open files.
//!
//! Powers the `Ctrl+T` / `#` symbol picker in VS Code.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolDef};

use crate::document::DocumentStore;
use crate::symbols::span_to_range;

/// Search for symbols across all open documents matching the query.
pub fn workspace_symbols(documents: &DocumentStore, query: &str) -> Vec<SymbolInformation> {
    let query_lower = query.to_lowercase();
    let mut results = Vec::new();

    for entry in documents.iter() {
        let uri_str = entry.key();
        let doc = entry.value();
        let uri = match Url::parse(uri_str) {
            Ok(u) => u,
            Err(_) => continue,
        };

        for def in &doc.index.definitions {
            // Skip locals/parameters — only top-level and class-member symbols
            if matches!(
                def.kind,
                SymKind::LocalVariable | SymKind::Parameter | SymKind::LoopVariable
            ) {
                continue;
            }

            if query.is_empty() || fuzzy_match(&def.name, &query_lower) {
                results.push(def_to_symbol_information(def, &uri, &doc.source));
            }
        }
    }

    // Sort: exact prefix matches first, then by name length, then alphabetical
    results.sort_by(|a, b| {
        let a_prefix = a.name.to_lowercase().starts_with(&query_lower);
        let b_prefix = b.name.to_lowercase().starts_with(&query_lower);
        b_prefix
            .cmp(&a_prefix)
            .then_with(|| a.name.len().cmp(&b.name.len()))
            .then_with(|| a.name.cmp(&b.name))
    });

    results
}

/// Simple fuzzy match: all query characters must appear in the name in order.
fn fuzzy_match(name: &str, query_lower: &str) -> bool {
    let name_lower = name.to_lowercase();
    let mut name_chars = name_lower.chars().peekable();
    for qch in query_lower.chars() {
        loop {
            match name_chars.next() {
                Some(nch) if nch == qch => break,
                Some(_) => {}
                None => return false,
            }
        }
    }
    true
}

fn sym_kind_to_symbol_kind(kind: SymKind) -> SymbolKind {
    match kind {
        SymKind::Class => SymbolKind::CLASS,
        SymKind::Method | SymKind::StaticMethod => SymbolKind::METHOD,
        SymKind::Constructor => SymbolKind::CONSTRUCTOR,
        SymKind::Getter => SymbolKind::PROPERTY,
        SymKind::Setter => SymbolKind::PROPERTY,
        SymKind::Field | SymKind::StaticField => SymbolKind::FIELD,
        SymKind::ModuleVariable => SymbolKind::VARIABLE,
        SymKind::Import | SymKind::ImportedSymbol => SymbolKind::MODULE,
        SymKind::LocalVariable | SymKind::Parameter | SymKind::LoopVariable => SymbolKind::VARIABLE,
    }
}

#[allow(deprecated)]
fn def_to_symbol_information(def: &SymbolDef, uri: &Url, source: &str) -> SymbolInformation {
    SymbolInformation {
        name: def.name.clone(),
        kind: sym_kind_to_symbol_kind(def.kind),
        tags: None,
        deprecated: None,
        location: Location {
            uri: uri.clone(),
            range: span_to_range(def.name_span, source),
        },
        container_name: def.container.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fuzzy_match() {
        assert!(fuzzy_match("FooBar", "fb"));
        assert!(fuzzy_match("FooBar", "foobar"));
        assert!(fuzzy_match("FooBar", ""));
        assert!(!fuzzy_match("FooBar", "bz"));
        assert!(fuzzy_match("toString", "ts"));
    }
}
