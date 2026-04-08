//! Go to implementation — find subclasses or method implementations.
//!
//! For a **class**: finds all classes (across all open documents) that extend it.
//! For a **method/getter/setter**: finds all implementations of that method name
//! in other classes across all open documents.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};

use crate::document::DocumentStore;
use crate::symbols::span_to_range;

/// Find implementations for the symbol at the given offset.
///
/// This searches across all open documents to find:
/// - Subclasses (when cursor is on a class name)
/// - Method implementations in other classes (when cursor is on a method)
pub fn goto_implementation(
    documents: &DocumentStore,
    current_uri: &str,
    current_index: &SymbolIndex,
    offset: usize,
    source: &str,
) -> Option<Vec<Location>> {
    // Is cursor on a definition?
    if let Some(def) = current_index.definition_at(offset) {
        return match def.kind {
            SymKind::Class => {
                let locations = find_subclasses(documents, &def.name);
                if locations.is_empty() {
                    None
                } else {
                    Some(locations)
                }
            }
            SymKind::Method
            | SymKind::StaticMethod
            | SymKind::Getter
            | SymKind::Setter
            | SymKind::Constructor => {
                let locations = find_method_implementations(
                    documents,
                    &def.name,
                    def.container.as_deref(),
                    current_uri,
                );
                if locations.is_empty() {
                    None
                } else {
                    Some(locations)
                }
            }
            _ => None,
        };
    }

    // Is cursor on a reference?
    if let Some(sym_ref) = current_index.reference_at(offset) {
        // Check if it refers to a class
        if let Some(def) = current_index.find_definition(&sym_ref.name) {
            if def.kind == SymKind::Class {
                let locations = find_subclasses(documents, &sym_ref.name);
                if !locations.is_empty() {
                    return Some(locations);
                }
            }
        }
        // Otherwise try to find method implementations
        let locations = find_method_implementations(documents, &sym_ref.name, None, current_uri);
        if !locations.is_empty() {
            return Some(locations);
        }
    }

    // Also check if cursor is on a class name at the definition line
    // (the class keyword + name area)
    let _ = source;
    None
}

/// Find all classes across all documents that extend `class_name`.
fn find_subclasses(documents: &DocumentStore, class_name: &str) -> Vec<Location> {
    let mut locations = Vec::new();

    for entry in documents.iter() {
        let uri_str = entry.key();
        let doc = entry.value();
        let uri = match Url::parse(uri_str) {
            Ok(u) => u,
            Err(_) => continue,
        };

        for sub in doc.index.subclasses(class_name) {
            locations.push(Location {
                uri: uri.clone(),
                range: span_to_range(sub.name_span, &doc.source),
            });
        }
    }

    locations
}

/// Find all implementations of a method name in classes across all documents,
/// excluding the original defining class.
fn find_method_implementations(
    documents: &DocumentStore,
    method_name: &str,
    exclude_container: Option<&str>,
    _current_uri: &str,
) -> Vec<Location> {
    let mut locations = Vec::new();

    for entry in documents.iter() {
        let uri_str = entry.key();
        let doc = entry.value();
        let uri = match Url::parse(uri_str) {
            Ok(u) => u,
            Err(_) => continue,
        };

        for def in &doc.index.definitions {
            if def.name == method_name
                && matches!(
                    def.kind,
                    SymKind::Method
                        | SymKind::StaticMethod
                        | SymKind::Getter
                        | SymKind::Setter
                        | SymKind::Constructor
                )
            {
                // Skip the original definition's container
                if let Some(excl) = exclude_container {
                    if def.container.as_deref() == Some(excl) {
                        continue;
                    }
                }
                locations.push(Location {
                    uri: uri.clone(),
                    range: span_to_range(def.name_span, &doc.source),
                });
            }
        }
    }

    locations
}

#[cfg(test)]
mod tests {
    use wren_analyzer::index::SymbolIndex;

    #[test]
    fn test_find_subclasses_within_file() {
        let src = "class Animal {}\nclass Dog is Animal {}\nclass Cat is Animal {}";
        let parsed = wren_syntax::parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);

        // Verify superclass tracking works
        let dog = index.find_class("Dog").unwrap();
        assert_eq!(dog.superclass.as_deref(), Some("Animal"));

        let subs = index.subclasses("Animal");
        assert_eq!(subs.len(), 2);
        let names: Vec<&str> = subs.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"Dog"));
        assert!(names.contains(&"Cat"));
    }

    #[test]
    fn test_no_subclasses() {
        let src = "class Leaf {}";
        let parsed = wren_syntax::parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);

        let subs = index.subclasses("Leaf");
        assert!(subs.is_empty());
    }
}
