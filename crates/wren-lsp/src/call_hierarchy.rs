//! Call hierarchy — prepare, incoming, and outgoing calls.
//!
//! Uses the symbol index to find method/function definitions and
//! call-site references (DotCall, ImplicitThisCall, Super).

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolDef};

use crate::program::{File, Program};
use crate::symbols::span_to_range;

fn item(file: &File, def: &SymbolDef) -> CallHierarchyItem {
    CallHierarchyItem {
        name: def.name.clone(),
        kind: sym_kind_to_lsp(def.kind),
        tags: None,
        detail: def.detail.clone(),
        uri: file.uri.clone(),
        range: span_to_range(def.full_span, &file.doc.source),
        selection_range: span_to_range(def.name_span, &file.doc.source),
        data: None,
    }
}

/// The methods that the symbol at `offset` in the first file can be.
fn methods_at(program: &Program, offset: usize) -> Vec<(&File, &SymbolDef)> {
    let places = program.places_at(offset).into_iter();
    places
        .filter(|place| place.ref_kind.is_none())
        .filter_map(|place| {
            let file = &program.files[place.file];
            let def = file.doc.index.definition_at(place.span.start)?;
            is_callable(def.kind).then_some((file, def))
        })
        .collect()
}

/// Prepare the call hierarchy item at the given offset.
pub fn prepare(program: &Program, offset: usize) -> Option<Vec<CallHierarchyItem>> {
    let file = &program.files[0];
    let index = &file.doc.index;
    let on_reference = index
        .reference_at(offset)
        .and_then(|reference| reference.definition)
        .map(|id| &index.definitions[id]);
    if let Some(def) = index.definition_at(offset).or(on_reference) {
        return is_callable(def.kind).then(|| vec![item(file, def)]);
    }
    let methods = methods_at(program, offset).into_iter();
    let items: Vec<_> = methods.map(|(file, def)| item(file, def)).collect();
    (!items.is_empty()).then_some(items)
}

/// Find incoming calls — who calls the method defined at `offset`?
pub fn incoming_calls(program: &Program, offset: usize) -> Vec<CallHierarchyIncomingCall> {
    let mut calls: Vec<CallHierarchyIncomingCall> = Vec::new();
    for place in program.places_at(offset) {
        let file = &program.files[place.file];
        if place.ref_kind.is_none() {
            continue;
        }
        // Find the enclosing method that contains this call site
        let Some(caller) = file.doc.index.method_at(place.span.start) else {
            continue;
        };
        let from = item(file, caller);
        let range = span_to_range(place.span, &file.doc.source);
        match calls.iter_mut().find(|call| call.from == from) {
            Some(existing) => existing.from_ranges.push(range),
            None => calls.push(CallHierarchyIncomingCall {
                from,
                from_ranges: vec![range],
            }),
        }
    }
    calls
}

/// Find outgoing calls — what does the method defined at `offset` call?
pub fn outgoing_calls(program: &Program, offset: usize) -> Vec<CallHierarchyOutgoingCall> {
    let caller = &program.files[0];
    let index = &caller.doc.index;
    let Some(method) = index.definition_at(offset).filter(|d| is_callable(d.kind)) else {
        return Vec::new();
    };

    let mut calls: Vec<CallHierarchyOutgoingCall> = Vec::new();
    for reference in &index.references {
        let is_inside = method.full_span.start <= reference.span.start
            && reference.span.end <= method.full_span.end;
        if !is_inside || reference.member.is_none() {
            continue;
        }
        let targets = match reference.definition {
            Some(id) => vec![(caller, &index.definitions[id])],
            None => methods_at(program, reference.span.start),
        };
        let range = span_to_range(reference.span, &caller.doc.source);
        for (file, target) in targets {
            let to = item(file, target);
            match calls.iter_mut().find(|call| call.to == to) {
                Some(existing) => existing.from_ranges.push(range),
                None => calls.push(CallHierarchyOutgoingCall {
                    to,
                    from_ranges: vec![range],
                }),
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
    use crate::program::tests::program;

    const SRC: &str = "class Foo {\n  bar() { }\n  baz() { bar() }\n}";

    #[test]
    fn test_prepare_on_method() {
        let program = program(&[("test.wren", SRC)]);
        for (offset, _) in SRC.match_indices("bar") {
            let items = prepare(&program, offset).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "bar");
        }
    }

    #[test]
    fn test_calls() {
        let caller = "import \"./test\" for Foo\nclass Qux {\n  qux(foo) { foo.bar() }\n}";
        let program = program(&[("test.wren", SRC), ("caller.wren", caller)]);
        let incoming = incoming_calls(&program, SRC.find("bar").unwrap());
        let names: Vec<_> = incoming.iter().map(|c| c.from.name.as_str()).collect();
        assert_eq!(names, ["baz", "qux"]);

        let outgoing = outgoing_calls(&program, SRC.find("baz").unwrap());
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].to.name, "bar");
    }
}
