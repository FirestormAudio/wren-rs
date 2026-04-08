//! Completion provider — returns candidates for the current cursor position.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};

/// Wren keywords for completion.
const KEYWORDS: &[&str] = &[
    "break",
    "class",
    "construct",
    "continue",
    "else",
    "false",
    "for",
    "foreign",
    "if",
    "import",
    "as",
    "in",
    "is",
    "null",
    "return",
    "static",
    "super",
    "this",
    "true",
    "var",
    "while",
];

/// Built-in core classes always available.
const BUILTIN_CLASSES: &[&str] = &[
    "Bool", "Class", "Fiber", "Fn", "List", "Map", "Null", "Num", "Object", "Range", "Sequence",
    "String", "System",
];

/// Generate completion items for the given index.
pub fn completions(index: &SymbolIndex, _offset: usize) -> Vec<CompletionItem> {
    let mut items = Vec::new();

    // Keywords
    for &kw in KEYWORDS {
        items.push(CompletionItem {
            label: kw.to_string(),
            kind: Some(CompletionItemKind::KEYWORD),
            detail: Some("keyword".to_string()),
            ..Default::default()
        });
    }

    // Built-in classes
    for &cls in BUILTIN_CLASSES {
        items.push(CompletionItem {
            label: cls.to_string(),
            kind: Some(CompletionItemKind::CLASS),
            detail: Some("built-in".to_string()),
            ..Default::default()
        });
    }

    // Symbols from the current file
    for def in index.completion_candidates() {
        let (kind, detail) = match def.kind {
            SymKind::Class => (CompletionItemKind::CLASS, "class"),
            SymKind::Method | SymKind::StaticMethod => (CompletionItemKind::METHOD, "method"),
            SymKind::Constructor => (CompletionItemKind::CONSTRUCTOR, "constructor"),
            SymKind::Getter => (CompletionItemKind::PROPERTY, "getter"),
            SymKind::Setter => (CompletionItemKind::PROPERTY, "setter"),
            SymKind::Field => (CompletionItemKind::FIELD, "field"),
            SymKind::StaticField => (CompletionItemKind::FIELD, "static field"),
            SymKind::ModuleVariable => (CompletionItemKind::VARIABLE, "module var"),
            SymKind::LocalVariable => (CompletionItemKind::VARIABLE, "local var"),
            SymKind::Parameter => (CompletionItemKind::VARIABLE, "parameter"),
            SymKind::LoopVariable => (CompletionItemKind::VARIABLE, "loop var"),
            SymKind::Import | SymKind::ImportedSymbol => (CompletionItemKind::MODULE, "import"),
        };

        let insert_text = if !def.params.is_empty()
            && matches!(
                def.kind,
                SymKind::Method | SymKind::StaticMethod | SymKind::Constructor
            ) {
            // Snippet with parameter placeholders
            let params: Vec<String> = def
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| format!("${{{}:{}}}", i + 1, p))
                .collect();
            Some(format!("{}({})", def.name, params.join(", ")))
        } else {
            None
        };

        let insert_text_format = if insert_text.is_some() {
            Some(InsertTextFormat::SNIPPET)
        } else {
            None
        };

        items.push(CompletionItem {
            label: def.detail.clone().unwrap_or_else(|| def.name.clone()),
            kind: Some(kind),
            detail: Some(detail.to_string()),
            insert_text,
            insert_text_format,
            ..Default::default()
        });
    }

    items
}
