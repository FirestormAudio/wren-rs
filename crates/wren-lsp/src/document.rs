//! Document management — tracks open files and caches parse results.

use dashmap::DashMap;
use wren_analyzer::index::SymbolIndex;
use wren_analyzer::AnalyzerDiagnostic;
use wren_syntax::ast::Module;

/// Cached state for a single open document.
pub struct DocumentState {
    /// The raw source text.
    pub source: String,
    /// Parsed AST.
    pub module: Module,
    /// Combined parse + analyzer diagnostics.
    pub diagnostics: Vec<AnalyzerDiagnostic>,
    /// Symbol index for IDE features.
    pub index: SymbolIndex,
}

/// Thread-safe document store.
pub struct DocumentStore {
    docs: DashMap<String, DocumentState>,
}

impl DocumentStore {
    pub fn new() -> Self {
        Self {
            docs: DashMap::new(),
        }
    }

    /// Update (or insert) a document, re-parsing and re-analyzing.
    pub fn update(&self, uri: String, source: String) -> Vec<AnalyzerDiagnostic> {
        let parse_result = wren_syntax::parser::parse(&source);
        let diagnostics = wren_analyzer::analyze(&source);
        let index = SymbolIndex::build(&parse_result.module);
        let state = DocumentState {
            source,
            module: parse_result.module,
            diagnostics: diagnostics.clone(),
            index,
        };
        self.docs.insert(uri, state);
        diagnostics
    }

    /// Remove a document.
    pub fn remove(&self, uri: &str) {
        self.docs.remove(uri);
    }

    /// Get a reference to a document's state.
    pub fn get(&self, uri: &str) -> Option<dashmap::mapref::one::Ref<'_, String, DocumentState>> {
        self.docs.get(uri)
    }

    /// Iterate all documents.
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = dashmap::mapref::multiple::RefMulti<'_, String, DocumentState>> {
        self.docs.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SRC: &str = r#"
var x = 42
System.print(x)
"#;

    const INVALID_SRC: &str = r#"
class Foo {
    // missing closing brace
"#;

    const UNUSED_VAR_SRC: &str = r#"
var unused = "hello"
System.print("world")
"#;

    #[test]
    fn update_caches_document() {
        let store = DocumentStore::new();
        store.update("file:///a.wren".to_string(), VALID_SRC.to_string());
        let doc = store
            .get("file:///a.wren")
            .expect("document should be stored");
        assert_eq!(doc.source, VALID_SRC);
    }

    #[test]
    fn update_returns_diagnostics_for_invalid_code() {
        let store = DocumentStore::new();
        let diags = store.update("file:///bad.wren".to_string(), INVALID_SRC.to_string());
        assert!(!diags.is_empty(), "invalid code should produce diagnostics");
    }

    #[test]
    fn update_returns_no_errors_for_valid_code() {
        let store = DocumentStore::new();
        let diags = store.update("file:///ok.wren".to_string(), VALID_SRC.to_string());
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == wren_analyzer::Severity::Error)
            .collect();
        assert!(
            errors.is_empty(),
            "valid code should not produce error diagnostics"
        );
    }

    #[test]
    fn diagnostics_cached_in_state_match_returned_diagnostics() {
        let store = DocumentStore::new();
        let returned = store.update("file:///c.wren".to_string(), UNUSED_VAR_SRC.to_string());
        let cached = store
            .get("file:///c.wren")
            .map(|d| d.diagnostics.clone())
            .unwrap_or_default();
        assert_eq!(
            returned.len(),
            cached.len(),
            "returned and cached diagnostics should be identical"
        );
    }

    #[test]
    fn remove_clears_document() {
        let store = DocumentStore::new();
        store.update("file:///rm.wren".to_string(), VALID_SRC.to_string());
        store.remove("file:///rm.wren");
        assert!(
            store.get("file:///rm.wren").is_none(),
            "document should be removed"
        );
    }

    #[test]
    fn iter_yields_all_open_documents() {
        let store = DocumentStore::new();
        store.update("file:///a.wren".to_string(), VALID_SRC.to_string());
        store.update("file:///b.wren".to_string(), VALID_SRC.to_string());
        let uris: Vec<String> = store.iter().map(|e| e.key().clone()).collect();
        assert!(uris.contains(&"file:///a.wren".to_string()));
        assert!(uris.contains(&"file:///b.wren".to_string()));
    }

    #[test]
    fn symbol_index_is_populated_for_class_definitions() {
        let src = "class Animal { speak() { } }";
        let store = DocumentStore::new();
        store.update("file:///animal.wren".to_string(), src.to_string());
        let doc = store.get("file:///animal.wren").unwrap();
        let has_animal = doc.index.definitions.iter().any(|d| d.name == "Animal");
        assert!(has_animal, "class Animal should appear in symbol index");
    }
}
