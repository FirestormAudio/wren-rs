//! Document symbol extraction from the AST.

use tower_lsp::lsp_types::*;
use wren_syntax::ast::*;
use wren_syntax::span::Span;

/// Extract document symbols (outline) from a parsed module.
pub fn document_symbols(module: &Module, source: &str) -> Vec<DocumentSymbol> {
    let mut symbols = Vec::new();
    for def in &module.definitions {
        if let Some(sym) = definition_symbol(def, source) {
            symbols.push(sym);
        }
    }
    symbols
}

fn definition_symbol(def: &Definition, source: &str) -> Option<DocumentSymbol> {
    match &def.kind {
        DefinitionKind::Class(class) => Some(class_symbol(class, source)),
        DefinitionKind::Variable(var) => Some(var_symbol(var, source)),
        DefinitionKind::Import(import) => Some(import_symbol(import, source)),
        DefinitionKind::Statement(_) => None,
    }
}

fn class_symbol(class: &ClassDecl, source: &str) -> DocumentSymbol {
    let range = span_to_range(class.span, source);
    let selection_range = span_to_range(class.name_span, source);

    let children: Vec<DocumentSymbol> = class
        .methods
        .iter()
        .map(|m| method_symbol(m, source))
        .collect();

    #[allow(deprecated)]
    DocumentSymbol {
        name: class.name.clone(),
        detail: if class.is_foreign {
            Some("foreign".to_string())
        } else {
            None
        },
        kind: SymbolKind::CLASS,
        tags: None,
        deprecated: None,
        range,
        selection_range,
        children: if children.is_empty() {
            None
        } else {
            Some(children)
        },
    }
}

fn method_symbol(method: &MethodDef, source: &str) -> DocumentSymbol {
    let range = span_to_range(method.span, source);
    let selection_range = span_to_range(method.signature.span, source);

    let name = match &method.signature.kind {
        SignatureKind::Getter(name) => name.clone(),
        SignatureKind::Method { name, params } => {
            format!(
                "{}({})",
                name,
                params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        SignatureKind::Setter { name, param } => {
            format!("{}=({})", name, param.name)
        }
        SignatureKind::Subscript { params } => {
            format!(
                "[{}]",
                params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        SignatureKind::SubscriptSetter {
            params,
            value_param,
        } => {
            format!(
                "[{}]=({})",
                params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                value_param.name
            )
        }
        SignatureKind::Initializer { name, params } => {
            format!(
                "construct {}({})",
                name,
                params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };

    let kind = if method.is_constructor {
        SymbolKind::CONSTRUCTOR
    } else {
        SymbolKind::METHOD
    };

    let mut detail_parts = Vec::new();
    if method.is_static {
        detail_parts.push("static");
    }
    if method.is_foreign {
        detail_parts.push("foreign");
    }
    let detail = if detail_parts.is_empty() {
        None
    } else {
        Some(detail_parts.join(" "))
    };

    #[allow(deprecated)]
    DocumentSymbol {
        name,
        detail,
        kind,
        tags: None,
        deprecated: None,
        range,
        selection_range,
        children: None,
    }
}

fn var_symbol(var: &VarDecl, source: &str) -> DocumentSymbol {
    let range = span_to_range(var.span, source);
    let selection_range = span_to_range(var.name_span, source);

    #[allow(deprecated)]
    DocumentSymbol {
        name: var.name.clone(),
        detail: None,
        kind: SymbolKind::VARIABLE,
        tags: None,
        deprecated: None,
        range,
        selection_range,
        children: None,
    }
}

fn import_symbol(import: &ImportStmt, source: &str) -> DocumentSymbol {
    let range = span_to_range(import.span, source);
    let selection_range = span_to_range(import.module_span, source);

    let children: Option<Vec<DocumentSymbol>> = if import.variables.is_empty() {
        None
    } else {
        Some(
            import
                .variables
                .iter()
                .map(|v| {
                    let r = span_to_range(v.span, source);
                    let sr = span_to_range(v.name_span, source);
                    let name = v.alias.clone().unwrap_or_else(|| v.name.clone());
                    #[allow(deprecated)]
                    DocumentSymbol {
                        name,
                        detail: Some(format!("from {}", import.module_name)),
                        kind: SymbolKind::NAMESPACE,
                        tags: None,
                        deprecated: None,
                        range: r,
                        selection_range: sr,
                        children: None,
                    }
                })
                .collect(),
        )
    };

    #[allow(deprecated)]
    DocumentSymbol {
        name: format!("import \"{}\"", import.module_name),
        detail: None,
        kind: SymbolKind::MODULE,
        tags: None,
        deprecated: None,
        range,
        selection_range,
        children,
    }
}

/// Convert a byte-offset `Span` to an LSP `Range` (line/character).
pub fn span_to_range(span: Span, source: &str) -> Range {
    let start = offset_to_position(span.start, source);
    let end = offset_to_position(span.end, source);
    Range { start, end }
}

/// Convert a byte offset to an LSP `Position`.
pub fn offset_to_position(offset: usize, source: &str) -> Position {
    let offset = offset.min(source.len());
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += ch.len_utf16() as u32;
        }
    }
    Position::new(line, col)
}
