//! Rename provider.

use std::collections::HashMap;

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, Symbol, SymbolIndex};
use wren_syntax::ast::Severity;
use wren_syntax::parser::parse;

use crate::program::{Place, Program};
use crate::symbols::span_to_range;

/// Instance methods of the classes that are built into the VM. Calls to these
/// look the same as calls to methods of the program, so renaming would break one
/// or the other.
const BUILT_IN_METHODS: &str = " abs acos addAll all any arity asin atan attributes byteAt \
    byteCount bytes call cbrt ceil clamp clear codePointAt codePoints contains containsKey cos \
    count each endsWith error exp floor fraction from indexOf insert isDone isEmpty isInclusive \
    isInfinity isInteger isNan iterate iterateByte iteratorValue join key keys log map max methods \
    min name pow reduce remove removeAt replace round self sign sin skip sort split sqrt \
    startsWith supertype swap take tan to toList toString transfer transferError trim trimEnd \
    trimStart truncate try type value values where ";

/// The places to change to rename the symbol at `offset`, or why it cannot be
/// renamed.
fn renamable(program: &Program, offset: usize) -> Result<Vec<Place>, String> {
    let index = &program.files[0].doc.index;
    let places = program.places_at(offset);
    if let Some(Symbol::Instance { name, .. }) = index.symbol_at(offset) {
        if BUILT_IN_METHODS.contains(&format!(" {name} ")) {
            return Err(format!("'{name}' is also a method of a built-in class"));
        }
    }
    let Some(definition) = places.iter().find(|place| place.ref_kind.is_none()) else {
        return Err("The definition is not part of this program".to_string());
    };
    let name =
        &program.files[definition.file].doc.source[definition.span.start..definition.span.end];
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !name.chars().all(is_name) || name.is_empty() {
        return Err("This is not a name".to_string());
    }
    Ok(places)
}

/// Prepare rename — check if the symbol at `offset` can be renamed and return
/// the range of the identifier.
pub fn prepare_rename(program: &Program, offset: usize) -> Option<PrepareRenameResponse> {
    let source = &program.files[0].doc.source;
    let places = renamable(program, offset).ok()?;
    places
        .iter()
        .find(|p| p.file == 0 && p.span.start <= offset && offset < p.span.end)
        .map(|place| PrepareRenameResponse::Range(span_to_range(place.span, source)))
}

/// The edits that rename the symbol at `offset`, or why it cannot be renamed.
pub fn rename(program: &Program, offset: usize, new_name: &str) -> Result<WorkspaceEdit, String> {
    let places = renamable(program, offset)?;

    let mut by_file: HashMap<usize, Vec<(Place, String)>> = HashMap::new();
    for place in places {
        let text = new_text(program, place, new_name);
        by_file.entry(place.file).or_default().push((place, text));
    }

    let mut changes = HashMap::new();
    for (file, edits) in by_file {
        let file = &program.files[file];
        let mut source = file.doc.source.clone();
        for (place, text) in edits.iter().rev() {
            source.replace_range(place.span.start..place.span.end, text);
        }
        if !means_the_same(&file.doc.index, &file.doc.source, &source) {
            let path = file.uri.path();
            return Err(format!(
                "'{new_name}' is not possible here, or already means something else in {path}"
            ));
        }
        let edits = edits.into_iter().map(|(place, new_text)| TextEdit {
            range: span_to_range(place.span, &file.doc.source),
            new_text,
        });
        changes.insert(file.uri.clone(), edits.collect());
    }
    Ok(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    })
}

/// What to write at a place. This is the new name, except where a variable is
/// imported from a file that is not part of the program.
fn new_text(program: &Program, place: Place, new_name: &str) -> String {
    let doc = &program.files[place.file].doc;
    let is_import = place.ref_kind.is_none()
        && doc.index.definitions.iter().any(|def| {
            def.kind == SymKind::ImportedSymbol
                && def.name_span == place.span
                && def.full_span == place.span
        });
    if is_import {
        let name = &doc.source[place.span.start..place.span.end];
        format!("{name} as {new_name}")
    } else {
        new_name.to_string()
    }
}

/// Whether all names in `new` refer to the same things as in `old`, which only
/// differs in names.
fn means_the_same(old: &SymbolIndex, old_source: &str, new: &str) -> bool {
    let errors = |source: &str| {
        let diagnostics = wren_analyzer::analyze(source);
        let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error);
        errors.count()
    };
    if errors(new) > errors(old_source) {
        return false;
    }
    let new = SymbolIndex::build(&parse(new).module);
    let same_references = old.references.len() == new.references.len()
        && old.references.iter().zip(&new.references).all(|(a, b)| {
            a.definition == b.definition
                && a.member.as_ref().map(|m| m.shape) == b.member.as_ref().map(|m| m.shape)
        });
    let same_definitions = old.definitions.len() == new.definitions.len()
        && old
            .definitions
            .iter()
            .zip(&new.definitions)
            .all(|(a, b)| a.kind == b.kind);

    same_references && same_definitions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::tests::program;

    /// Rename the symbol at `at` in the first file, and return all files.
    fn renamed(files: &[(&str, &str)], at: &str, new_name: &str) -> Result<Vec<String>, String> {
        let program = program(files);
        let edit = rename(&program, files[0].1.find(at).unwrap(), new_name)?;
        let changes = edit.changes.unwrap();
        let mut result = Vec::new();
        for (name, source) in files {
            let mut lines: Vec<String> = source.split('\n').map(String::from).collect();
            let change = changes.iter().find(|(uri, _)| uri.path().ends_with(name));
            for edit in change.iter().flat_map(|(_, edits)| edits.iter().rev()) {
                let (start, end) = (edit.range.start, edit.range.end);
                lines[start.line as usize].replace_range(
                    start.character as usize..end.character as usize,
                    &edit.new_text,
                );
            }
            result.push(lines.join("\n"));
        }
        Ok(result)
    }

    fn renamed_one(source: &str, at: &str, new_name: &str) -> Result<String, String> {
        renamed(&[("a.wren", source)], at, new_name).map(|mut files| files.remove(0))
    }

    #[test]
    fn only_renames_the_variable() {
        let source = "class A {\n  x { 1 }\n  y(x) { x + this.x }\n}\nvar x = 2\nx";
        assert_eq!(
            renamed_one(source, "x)", "z").unwrap(),
            "class A {\n  x { 1 }\n  y(z) { z + this.x }\n}\nvar x = 2\nx"
        );
        assert_eq!(
            renamed_one(source, "x = 2", "z").unwrap(),
            "class A {\n  x { 1 }\n  y(x) { x + this.x }\n}\nvar z = 2\nz"
        );
        assert_eq!(
            renamed_one(source, "x {", "z").unwrap(),
            "class A {\n  z { 1 }\n  y(x) { x + this.z }\n}\nvar x = 2\nx"
        );
    }

    #[test]
    fn renames_getters_with_setters_and_constructors() {
        let source = "class A {\n  construct new() { x = 1 }\n  x { _x }\n  x=(v) { _x = v }\n}\nA.new().x = 2";
        assert_eq!(
            renamed_one(source, "x {", "y").unwrap(),
            "class A {\n  construct new() { y = 1 }\n  y { _x }\n  y=(v) { _x = v }\n}\nA.new().y = 2"
        );
        assert_eq!(
            renamed_one(source, "_x", "_y").unwrap(),
            "class A {\n  construct new() { x = 1 }\n  x { _y }\n  x=(v) { _y = v }\n}\nA.new().x = 2"
        );
        assert_eq!(
            renamed_one(source, "new", "make").unwrap(),
            "class A {\n  construct make() { x = 1 }\n  x { _x }\n  x=(v) { _x = v }\n}\nA.make().x = 2"
        );
    }

    #[test]
    fn refuses_names_that_would_change_the_meaning() {
        let source = "var a = 1
var b = 2
{
  var c = 3
  a + c
}
class A {
  m { _f }
  n { m }
  o(p) { p + m }
  count { 1 }
}
class B {
  q { 1 }
}";
        for (at, new_name) in [
            ("a = 1", "b"),    // already defined
            ("a = 1", "c"),    // hidden by the local
            ("a = 1", "for"),  // a keyword
            ("a = 1", "1x"),   // not a name
            ("a = 1", "x y"),  // two names
            ("a = 1", ""),     // nothing
            ("c = 3", "a"),    // hides the variable
            ("_f", "f"),       // no longer a field
            ("_f", "__f"),     // no longer an instance field
            ("m {", "n"),      // another method of the class
            ("m {", "p"),      // hidden by the parameter
            ("count", "size"), // also a method of List
        ] {
            let result = renamed_one(source, at, new_name);
            assert!(result.is_err(), "{at} -> {new_name}: {result:?}");
        }
        // Methods of other classes do not matter.
        assert!(renamed_one(source, "m {", "q").is_ok());
    }

    #[test]
    fn renames_in_all_files() {
        let files = [
            ("b.wren", "import \"./a\" for Foo\nFoo.new()"),
            ("a.wren", "class Foo {\n  construct new() {}\n}"),
            ("c.wren", "import \"./a\" for Foo as Bar\nBar.new()"),
        ];
        assert_eq!(
            renamed(&files, "Foo", "Baz").unwrap(),
            [
                "import \"./a\" for Baz\nBaz.new()",
                "class Baz {\n  construct new() {}\n}",
                "import \"./a\" for Baz as Bar\nBar.new()",
            ]
        );
    }

    #[test]
    fn imports_from_unknown_files_get_an_alias() {
        let source = "import \"random\" for Random\nRandom.new()";
        assert_eq!(
            renamed_one(source, "Random", "Dice").unwrap(),
            "import \"random\" for Random as Dice\nDice.new()"
        );
        assert!(renamed_one("System.print(1)", "System", "Foo").is_err());
        assert!(renamed_one("System.print(1)", "print", "foo").is_err());
    }
}
