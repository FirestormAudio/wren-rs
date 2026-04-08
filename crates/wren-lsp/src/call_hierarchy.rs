//! Call hierarchy — prepare, incoming, and outgoing calls.
//!
//! Uses the symbol index to find method/function definitions and
//! call-site references (DotCall, ImplicitThisCall, Super).

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};

use crate::symbols::span_to_range;

/// Prepare the call hierarchy item at the given offset.
pub fn prepare(
    index: &SymbolIndex,
    offset: usize,
    uri: &Url,
    source: &str,
) -> Option<Vec<CallHierarchyItem>> {
    // Is cursor on a definition?
    if let Some(def) = index.definition_at(offset) {
        if is_callable(def.kind) {
            return Some(vec![CallHierarchyItem {
                name: def.name.clone(),
                kind: sym_kind_to_lsp(def.kind),
                tags: None,
                detail: def.detail.clone(),
                uri: uri.clone(),
                range: span_to_range(def.full_span, source),
                selection_range: span_to_range(def.name_span, source),
                data: None,
            }]);
        }
    }

    // Is cursor on a reference to a callable?
    if let Some(sym_ref) = index.reference_at(offset) {
        // Find corresponding definition
        if let Some(def) = index.find_definition(&sym_ref.name) {
            if is_callable(def.kind) {
                return Some(vec![CallHierarchyItem {
                    name: def.name.clone(),
                    kind: sym_kind_to_lsp(def.kind),
                    tags: None,
                    detail: def.detail.clone(),
                    uri: uri.clone(),
                    range: span_to_range(def.full_span, source),
                    selection_range: span_to_range(def.name_span, source),
                    data: None,
                }]);
            }
        }
    }

    None
}

/// Find incoming calls — who calls this method?
pub fn incoming_calls(
    index: &SymbolIndex,
    name: &str,
    uri: &Url,
    source: &str,
) -> Vec<CallHierarchyIncomingCall> {
    let refs = index.find_references(name);
    let mut calls = Vec::new();

    for sym_ref in refs {
        // Find the enclosing method/function that contains this call site
        if let Some(container) = index.method_at(sym_ref.span.start) {
            let from = CallHierarchyItem {
                name: container.name.clone(),
                kind: sym_kind_to_lsp(container.kind),
                tags: None,
                detail: container.detail.clone(),
                uri: uri.clone(),
                range: span_to_range(container.full_span, source),
                selection_range: span_to_range(container.name_span, source),
                data: None,
            };

            // Check if we already have an entry for this container
            if let Some(existing) = calls.iter_mut().find(|c: &&mut CallHierarchyIncomingCall| {
                c.from.name == container.name
                    && c.from.selection_range == span_to_range(container.name_span, source)
            }) {
                existing
                    .from_ranges
                    .push(span_to_range(sym_ref.span, source));
            } else {
                calls.push(CallHierarchyIncomingCall {
                    from,
                    from_ranges: vec![span_to_range(sym_ref.span, source)],
                });
            }
        }
    }

    calls
}

/// Find outgoing calls — what does this method call?
pub fn outgoing_calls(
    index: &SymbolIndex,
    def_name: &str,
    uri: &Url,
    source: &str,
) -> Vec<CallHierarchyOutgoingCall> {
    // Find the definition to get its span
    let container = match index.find_definition(def_name) {
        Some(d) if is_callable(d.kind) => d,
        _ => return Vec::new(),
    };

    let mut calls = Vec::new();

    // Look for all references that fall within this method's body
    for sym_ref in &index.references {
        if sym_ref.span.start >= container.full_span.start
            && sym_ref.span.end <= container.full_span.end
        {
            // Find the target definition
            if let Some(target) = index.find_definition(&sym_ref.name) {
                if is_callable(target.kind) && target.name != def_name {
                    let to = CallHierarchyItem {
                        name: target.name.clone(),
                        kind: sym_kind_to_lsp(target.kind),
                        tags: None,
                        detail: target.detail.clone(),
                        uri: uri.clone(),
                        range: span_to_range(target.full_span, source),
                        selection_range: span_to_range(target.name_span, source),
                        data: None,
                    };

                    if let Some(existing) =
                        calls.iter_mut().find(|c: &&mut CallHierarchyOutgoingCall| {
                            c.to.name == target.name
                                && c.to.selection_range == span_to_range(target.name_span, source)
                        })
                    {
                        existing
                            .from_ranges
                            .push(span_to_range(sym_ref.span, source));
                    } else {
                        calls.push(CallHierarchyOutgoingCall {
                            to,
                            from_ranges: vec![span_to_range(sym_ref.span, source)],
                        });
                    }
                }
            }
        }
    }

    calls
}

fn is_callable(kind: SymKind) -> bool {
    matches!(
        kind,
        SymKind::Method
            | SymKind::Constructor
            | SymKind::StaticMethod
            | SymKind::Getter
            | SymKind::Setter
    )
}

fn sym_kind_to_lsp(kind: SymKind) -> SymbolKind {
    match kind {
        SymKind::Class => SymbolKind::CLASS,
        SymKind::Method | SymKind::StaticMethod => SymbolKind::METHOD,
        SymKind::Constructor => SymbolKind::CONSTRUCTOR,
        SymKind::Getter | SymKind::Setter => SymbolKind::PROPERTY,
        SymKind::Field | SymKind::StaticField => SymbolKind::FIELD,
        SymKind::ModuleVariable => SymbolKind::VARIABLE,
        _ => SymbolKind::FUNCTION,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wren_analyzer::index::SymbolIndex;

    #[test]
    fn test_prepare_on_method() {
        let src = "class Foo {\n  bar() { }\n}";
        let parsed = wren_syntax::parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);
        let uri = Url::parse("file:///test.wren").unwrap();

        // Find "bar" offset
        let offset = src.find("bar").unwrap();
        let result = prepare(&index, offset, &uri, src);
        assert!(result.is_some());
        let items = result.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "bar");
    }

    #[test]
    fn test_incoming_calls() {
        let src = "class Foo {\n  bar() { }\n  baz() { bar() }\n}";
        let parsed = wren_syntax::parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);
        let uri = Url::parse("file:///test.wren").unwrap();

        let calls = incoming_calls(&index, "bar", &uri, src);
        // baz calls bar, so there should be 1 incoming call from baz
        assert!(!calls.is_empty(), "expected incoming calls from baz to bar");
    }
}
