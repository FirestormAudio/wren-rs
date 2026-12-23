//! Hover provider — shows type/signature information on hover.

use std::fmt::Write as _;
use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolDef, SymbolIndex};

/// Generate hover information for the symbol at `offset`.
pub fn hover(index: &SymbolIndex, offset: usize) -> Option<Hover> {
    // Check if cursor is on a definition
    if let Some(def) = index.definition_at(offset) {
        return Some(make_hover(def));
    }

    // Check if cursor is on a reference — find the definition for it
    if let Some(sym_ref) = index.reference_at(offset) {
        // Try to find the definition
        if let Some(def) = index.definitions_of(sym_ref).first() {
            return Some(make_hover(def));
        }
        // Show what we know about the reference
        return Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("`{}`", sym_ref.name),
            }),
            range: None,
        });
    }

    None
}

fn make_hover(def: &SymbolDef) -> Hover {
    let mut parts = Vec::new();

    // Code block with signature
    let sig = match def.kind {
        SymKind::Class => {
            let mut s = String::new();
            if def.is_foreign {
                s.push_str("foreign ");
            }
            write!(s, "class {}", def.name).unwrap();
            s
        }
        SymKind::Method
        | SymKind::StaticMethod
        | SymKind::Constructor
        | SymKind::Getter
        | SymKind::Setter => {
            let mut s = String::new();
            if let Some(container) = &def.container {
                s.push_str(container);
                s.push('.');
            }
            if def.is_foreign {
                s.push_str("foreign ");
            }
            if let Some(detail) = &def.detail {
                s.push_str(detail);
            } else {
                s.push_str(&def.name);
            }
            s
        }
        SymKind::Field => format!("_{}", def.name.strip_prefix('_').unwrap_or(&def.name)),
        SymKind::StaticField => {
            format!("__{}", def.name.strip_prefix("__").unwrap_or(&def.name))
        }
        SymKind::ModuleVariable => format!("var {}", def.name),
        SymKind::LocalVariable => format!("var {} (local)", def.name),
        SymKind::Parameter => format!("{} (parameter)", def.name),
        SymKind::LoopVariable => format!("{} (loop variable)", def.name),
        SymKind::Import => format!("import \"{}\"", def.name),
        SymKind::ImportedSymbol => {
            let mut s = def.name.clone();
            if let Some(detail) = &def.detail {
                write!(s, " ({detail})").unwrap();
            }
            s
        }
    };

    parts.push(format!("```wren\n{sig}\n```"));

    if let Some(doc) = &def.doc {
        parts.push(doc.clone());
    }

    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: parts.join("\n\n"),
        }),
        range: None,
    }
}
