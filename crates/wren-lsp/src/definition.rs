//! Go-to-definition provider.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::SymKind;

use crate::program::Program;
use crate::symbols::span_to_range;

/// Find where the symbol at `offset` is defined. Calls of a method on an unknown
/// class can have several results.
pub fn goto_definition(program: &Program, offset: usize) -> Option<GotoDefinitionResponse> {
    let file = &program.files[0];
    // The definition in this file, like the setter rather than the getter.
    let exact = file
        .doc
        .index
        .reference_at(offset)
        .and_then(|reference| reference.definition)
        .map(|id| &file.doc.index.definitions[id])
        .filter(|def| def.kind != SymKind::ImportedSymbol);
    if let Some(def) = exact {
        return Some(GotoDefinitionResponse::Scalar(Location {
            uri: file.uri.clone(),
            range: span_to_range(def.name_span, &file.doc.source),
        }));
    }

    let mut definitions = program.places_at(offset);
    definitions.retain(|place| place.ref_kind.is_none());
    // If we're on a definition itself, nothing to jump to.
    definitions.retain(|place| {
        place.file != 0 || !(place.span.start <= offset && offset < place.span.end)
    });
    if definitions.is_empty() {
        return None;
    }
    let locations = definitions.into_iter().map(|place| program.location(place));
    Some(GotoDefinitionResponse::Array(locations.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::tests::program;

    /// Where the symbol at `at` in the first file is defined, as "file:line".
    fn definitions(files: &[(&str, &str)], at: &str) -> Vec<String> {
        let program = program(files);
        let offset = files[0].1.rfind(at).unwrap();
        let locations = match goto_definition(&program, offset) {
            None => Vec::new(),
            Some(GotoDefinitionResponse::Scalar(location)) => vec![location],
            Some(GotoDefinitionResponse::Array(locations)) => locations,
            Some(GotoDefinitionResponse::Link(_)) => unreachable!(),
        };
        let describe = |location: Location| {
            let file = location.uri.path().rsplit('/').next().unwrap().to_string();
            format!("{file}:{}", location.range.start.line + 1)
        };
        locations.into_iter().map(describe).collect()
    }

    #[test]
    fn finds_definitions_in_this_and_other_files() {
        let files = [
            (
                "a.wren",
                "import \"./b\" for Foo\nclass Bar {\n  x { 1 }\n  x=(v) { v }\n  y { x }\n  z { x = 2 }\n}\nBar.w\nFoo.make.x",
            ),
            ("b.wren", "\nclass Foo {\n  static make { 1 }\n}"),
        ];
        assert_eq!(definitions(&files, "Foo"), ["b.wren:2"]);
        assert_eq!(definitions(&files, "make"), ["b.wren:3"]);
        assert_eq!(definitions(&files, "x }"), ["a.wren:3"]);
        assert_eq!(definitions(&files, "x = 2"), ["a.wren:4"]);
        assert_eq!(definitions(&files, "x"), ["a.wren:3", "a.wren:4"]);
        assert!(definitions(&files, "w").is_empty());
        assert!(definitions(&files, "Bar {").is_empty());
    }
}
