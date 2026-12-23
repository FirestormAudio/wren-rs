//! Document management — caches the parse results of open files and of the other
//! files in the workspace.

use std::path::Path;
use std::sync::Arc;

use dashmap::DashMap;
use tower_lsp::lsp_types::Url;
use wren_analyzer::index::SymbolIndex;
use wren_analyzer::AnalyzerDiagnostic;
use wren_syntax::ast::Module;

/// Cached state for a single document.
pub struct DocumentState {
    /// The raw source text.
    pub source: String,
    /// Parsed AST.
    pub module: Module,
    /// Combined parse + analyzer diagnostics.
    pub diagnostics: Vec<AnalyzerDiagnostic>,
    /// Symbol index for IDE features.
    pub index: SymbolIndex,
    /// Whether the editor has the file open. Its contents can then differ from
    /// what is on disk.
    pub is_open: bool,
}

/// Thread-safe document store.
pub struct DocumentStore {
    docs: DashMap<Url, Arc<DocumentState>>,
}

impl DocumentStore {
    pub fn new() -> Self {
        Self {
            docs: DashMap::new(),
        }
    }

    fn analyze(source: String, is_open: bool) -> Arc<DocumentState> {
        let parse_result = wren_syntax::parser::parse(&source);
        let index = SymbolIndex::build(&parse_result.module);
        let diagnostics = wren_analyzer::analyze_parsed(&parse_result, &index);
        Arc::new(DocumentState {
            source,
            module: parse_result.module,
            diagnostics,
            index,
            is_open,
        })
    }

    /// Set the contents of a document that is open in the editor.
    pub fn open(&self, uri: &Url, source: String) -> Arc<DocumentState> {
        let state = Self::analyze(source, true);
        self.docs.insert(uri.clone(), state.clone());
        state
    }

    /// Go back to the contents on disk of a document that was open.
    pub fn close(&self, uri: &Url) {
        self.docs.remove(uri);
        self.load(uri);
    }

    /// Read a document from disk, unless it is open.
    pub fn load(&self, uri: &Url) {
        let source = uri
            .to_file_path()
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok());
        let state = source.map(|source| Self::analyze(source, false));
        // The document may have been opened in the meantime.
        self.docs.remove_if(uri, |_, doc| !doc.is_open);
        if let Some(state) = state {
            self.docs.entry(uri.clone()).or_insert(state);
        }
    }

    /// Load all Wren files in a directory and the directories in it.
    pub fn load_directory(&self, directory: &Path) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // This does not follow links, so there cannot be cycles.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            let is_ignored = name.to_string_lossy().starts_with('.')
                || name == "node_modules"
                || name == "target";
            if kind.is_dir() && !is_ignored {
                self.load_directory(&path);
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "wren") {
                if let Ok(uri) = Url::from_file_path(&path) {
                    self.load(&uri);
                }
            }
        }
    }

    /// Get a document's state.
    pub fn get(&self, uri: &Url) -> Option<Arc<DocumentState>> {
        self.docs.get(uri).map(|doc| doc.clone())
    }

    /// All documents, in a fixed order.
    pub fn all(&self) -> Vec<(Url, Arc<DocumentState>)> {
        let mut all: Vec<_> = self
            .docs
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_documents_have_the_contents_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wren");
        std::fs::write(&path, "var a = 1").unwrap();
        let uri = Url::from_file_path(&path).unwrap();
        let store = DocumentStore::new();
        let source = || store.get(&uri).map(|doc| doc.source.clone());

        store.load(&uri);
        assert_eq!(source().unwrap(), "var a = 1");
        store.open(&uri, "var b = 2".to_string());
        store.load(&uri);
        assert_eq!(source().unwrap(), "var b = 2");
        store.close(&uri);
        assert_eq!(source().unwrap(), "var a = 1");
        std::fs::write(&path, "var c = 3").unwrap();
        store.load(&uri);
        assert_eq!(source().unwrap(), "var c = 3");
        std::fs::remove_file(&path).unwrap();
        store.load(&uri);
        assert_eq!(source(), None);
    }

    #[test]
    fn loads_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["lib", "node_modules", ".git"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
            std::fs::write(dir.path().join(name).join("a.wren"), "").unwrap();
        }
        std::fs::write(dir.path().join("b.wren"), "").unwrap();
        std::fs::write(dir.path().join("b.txt"), "").unwrap();
        let store = DocumentStore::new();
        store.load_directory(dir.path());
        assert_eq!(store.all().len(), 2);
    }

    #[test]
    fn diagnostics_include_parse_and_analyzer_messages() {
        let store = DocumentStore::new();
        let uri = Url::parse("file:///a.wren").unwrap();
        let count = |source: &str| store.open(&uri, source.to_string()).diagnostics.len();
        assert_eq!(count("class Foo {"), 1);
        assert_eq!(count("var unused = 1"), 1);
        assert_eq!(count("System.print(1)"), 0);
    }
}
