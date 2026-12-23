//! Rename provider.

use std::collections::HashMap;

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{Receiver, SymKind, Symbol, SymbolIndex};
use wren_syntax::ast::Severity;
use wren_syntax::parser::parse;

use crate::program::{ClassName, Method, Place, Program};
use crate::symbols::span_to_range;

/// Instance methods of the classes that are built into the VM. Calls to these
/// look the same as calls to methods of the program, so renaming would break one
/// or the other.
const BUILT_IN_METHODS: &str = " abs acos add addAll all any arity asin atan attributes \
    byteAt byteAt_ byteCount byteCount_ bytes call cbrt ceil clamp clear codePointAt \
    codePointAt_ codePoints contains containsKey cos count each endsWith error exp float floor \
    fraction from indexOf insert int isDone isEmpty isInclusive isInfinity isInteger isNan \
    iterate iterateByte_ iterate_ iteratorValue iteratorValue_ join key keyIteratorValue_ keys \
    log log2 map max methods min name pow reduce remove removeAt replace round sample seed_ self \
    shuffle sign sin skip sort split sqrt startsWith supertype swap take tan to toList toString \
    transfer transferError trim trimEnd trimStart trim_ truncate try type value \
    valueIteratorValue_ values where quicksort_ partition_ addCore_ is same ";

/// Methods that every object has.
const OBJECT_METHODS: [&str; 2] = ["toString", "type"];

/// Methods that every class has.
const CLASS_METHODS: [&str; 5] = ["attributes", "name", "supertype", "toString", "type"];

fn is_built_in_method(name: &str) -> bool {
    BUILT_IN_METHODS.contains(&format!(" {name} "))
}

/// The symbol at `offset` and the places to change to rename it, or why it
/// cannot be renamed.
fn renamable(program: &Program, offset: usize) -> Result<(Option<Method>, Vec<Place>), String> {
    let places = program.places_at(offset);
    let method = program.method_at(offset);
    if let Some(method) = &method {
        if method.class.is_none() && is_built_in_method(&method.name) {
            return Err(format!(
                "'{}' is also a method of a built-in class",
                method.name
            ));
        }
    }
    let Some(definition) = places.iter().find(|place| place.ref_kind.is_none()) else {
        return Err("The definition is not part of this program".to_string());
    };
    let name =
        &program.files[definition.file].doc.source[definition.span.start..definition.span.end];
    if !name.chars().all(is_name_char) || name.is_empty() {
        return Err("This is not a name".to_string());
    }
    if let Some(method) = &method {
        check_calls(program, method)?;
        check_super_calls(program, method)?;
    }
    if method.is_some() || program.is_visible_in_other_files(*definition) {
        check_files(program, name, &places)?;
    }
    Ok((method, places))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Fail if a call may or may not be to `method`.
fn check_calls(program: &Program, method: &Method) -> Result<(), String> {
    let (name, shape) = (&method.name, method.shape);
    let has_static = program.files.iter().any(|file| {
        let index = &file.doc.index;
        (0..index.definitions.len()).any(|id| {
            matches!(index.symbol_of_definition(id),
                Symbol::Static { name: n, shape: s, .. } if n == *name && s == shape)
        })
    });
    for (position, file) in program.files.iter().enumerate() {
        for reference in &file.doc.index.references {
            let Some(member) = &reference.member else {
                continue;
            };
            if reference.name != *name || member.shape != shape {
                continue;
            }
            let is_uncertain = match &member.receiver {
                Receiver::Instance(_) => false,
                Receiver::Unknown => has_static,
                Receiver::Class(class) => match program.class_named(position, class) {
                    ClassName::Class(..) | ClassName::BuiltIn => false,
                    ClassName::Variable => has_static,
                    ClassName::Unknown => true,
                },
            };
            if is_uncertain {
                let range = span_to_range(reference.span, &file.doc.source);
                return Err(format!(
                    "It is not certain which method is called by '{name}' in line {} of {}",
                    range.start.line + 1,
                    file.uri.path()
                ));
            }
        }
    }
    Ok(())
}

/// Fail if `super(...)` in a method with the same name refers to `method`, or
/// would refer to something else if `method` had another name.
fn check_super_calls(program: &Program, method: &Method) -> Result<(), String> {
    for (position, file) in program.files.iter().enumerate() {
        let index = &file.doc.index;
        for call in &index.super_calls {
            let caller = &index.definitions[call.method];
            if caller.name != method.name {
                continue;
            }
            let caller_shape = caller.shape == Some(method.shape);
            let class = caller.container.as_deref().unwrap_or("");
            let is_tied = match (&method.class, index.symbol_of_definition(call.method)) {
                // Methods with the same name and shape are renamed together.
                (None, Symbol::Instance { .. }) => caller_shape != (call.shape == method.shape),
                (Some(renamed), Symbol::Static { .. }) => {
                    let class = program.class_named(position, class);
                    let is_caller = class == *renamed && caller_shape;
                    let is_called =
                        call.shape == method.shape && program.is_subclass(&class, renamed);
                    is_caller || is_called
                }
                _ => false,
            };
            if is_tied {
                return Err(format!(
                    "The method with this name in class '{class}' calls the one of its \
                     superclass with 'super', which needs them to have the same name"
                ));
            }
        }
    }
    Ok(())
}

/// Fail if a file may use `name`, but that cannot be told for sure.
fn check_files(program: &Program, name: &str, places: &[Place]) -> Result<(), String> {
    for file in &program.files {
        let mut words = file.doc.source.split(|c| !is_name_char(c));
        if words.any(|word| word == name) && has_syntax_error(&file.doc.source) {
            return Err(format!("There is a syntax error in {}", file.uri.path()));
        }
    }
    for (uri, import) in &program.uncertain_imports {
        let last = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
        let is_used = places.iter().any(|place| {
            let path = program.files[place.file].uri.path().to_string();
            last(path.trim_end_matches(".wren")) == last(import)
        });
        if is_used {
            return Err(format!(
                "It is not certain which file is meant by import \"{import}\" in {}",
                uri.path()
            ));
        }
    }
    Ok(())
}

fn has_syntax_error(source: &str) -> bool {
    let diagnostics = parse(source).diagnostics;
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

/// Fail if a class would override a method, or stop doing so, if `method` was
/// called `new_name`.
fn check_overrides(program: &Program, method: &Method, new_name: &str) -> Result<(), String> {
    let built_in = Err(format!(
        "'{new_name}' is also a method of a built-in superclass"
    ));
    if method.class.is_some() {
        return if CLASS_METHODS.contains(&new_name) {
            built_in
        } else {
            Ok(())
        };
    }
    if OBJECT_METHODS.contains(&new_name) {
        return built_in;
    }

    // The classes that have an instance method with this name.
    let classes_with = |name: &str| {
        let symbol = Symbol::Instance {
            name: name.to_string(),
            shape: method.shape,
        };
        let mut classes = Vec::new();
        for (position, file) in program.files.iter().enumerate() {
            let index = &file.doc.index;
            for (id, def) in index.definitions.iter().enumerate() {
                if index.symbol_of_definition(id) == symbol {
                    let class = def.container.as_deref().unwrap_or("");
                    classes.push((program.class_named(position, class), class.to_string()));
                }
            }
        }
        classes
    };
    let others = classes_with(new_name);
    for (class, _) in classes_with(&method.name) {
        let ancestors = program.ancestors(&class);
        if is_built_in_method(new_name) && ancestors.contains(&ClassName::BuiltIn) {
            return built_in;
        }
        for (other, name) in &others {
            if ancestors.contains(other) || program.is_subclass(other, &class) {
                return Err(format!(
                    "Class '{name}' already has a method '{new_name}', and one of the classes \
                     inherits from the other"
                ));
            }
        }
    }
    Ok(())
}

/// Prepare rename — check if the symbol at `offset` can be renamed and return
/// the range of the identifier.
pub fn prepare_rename(program: &Program, offset: usize) -> Option<PrepareRenameResponse> {
    let source = &program.files[0].doc.source;
    let (_, places) = renamable(program, offset).ok()?;
    places
        .iter()
        .find(|p| p.file == 0 && p.span.start <= offset && offset < p.span.end)
        .map(|place| PrepareRenameResponse::Range(span_to_range(place.span, source)))
}

/// The edits that rename the symbol at `offset`, or why it cannot be renamed.
pub fn rename(program: &Program, offset: usize, new_name: &str) -> Result<WorkspaceEdit, String> {
    let (method, places) = renamable(program, offset)?;
    if let Some(method) = &method {
        check_overrides(program, method, new_name)?;
    }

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

    /// Expects that renaming in the first file is refused for a reason.
    fn refuses(files: &[(&str, &str)], at: &str, new_name: &str, reason: &str) {
        let error = renamed(files, at, new_name).expect_err(at);
        assert!(error.contains(reason), "{at}: {error}");
    }

    fn refuses_one(source: &str, at: &str, new_name: &str, reason: &str) {
        refuses(&[("a.wren", source)], at, new_name, reason);
    }

    #[test]
    fn refuses_methods_that_super_calls_by_name() {
        let source = "class A {
  construct new() {}
  construct other() {}
  f() { 1 }
  f(x) { x }
  g(x) { x }
}
class B is A {
  construct new() { super() }
  f() { super(1) }
  g(x) { super(x) }
}
class C {
  construct new() {}
}";
        refuses_one(source, "new", "make", "super");
        refuses_one(source, "new() { super", "make", "super");
        refuses_one(source, "f()", "h", "super");
        refuses_one(source, "f(x)", "h", "super");
        assert!(renamed_one(source, "other", "make").is_ok());
        assert!(renamed_one(source, "g", "h").is_ok());

        let files = [
            ("a.wren", "class A {\n  construct new() {}\n}"),
            (
                "b.wren",
                "import \"./a\" for A as X\nclass B is X {\n  construct new() { super() }\n}",
            ),
        ];
        refuses(&files, "new", "make", "super");
    }

    #[test]
    fn constructors_of_unrelated_classes_can_be_renamed() {
        let source = "class C {\n  construct new() {}\n}
class A {\n  construct new() {}\n}
class B is A {\n  construct new() { super() }\n}\nC.new()";
        let result = renamed_one(source, "new", "make").unwrap();
        assert!(
            result.starts_with("class C {\n  construct make() {}\n}\nclass A {\n  construct new")
        );
        assert!(result.ends_with("C.make()"));
    }

    #[test]
    fn refuses_to_override_or_be_overridden() {
        let source = "class B {
  m { 1 }
  n { m }
}
class C is B {
  q { 2 }
}
class D {
  r { 3 }
}";
        refuses_one(source, "m {", "q", "'C'");
        refuses_one(source, "q {", "m", "'B'");
        refuses_one(source, "m {", "toString", "built-in");
        assert!(renamed_one(source, "m {", "r").is_ok());
        assert!(renamed_one(source, "m {", "count").is_ok());

        refuses_one(
            "class S is Sequence {\n  m { 1 }\n}",
            "m",
            "count",
            "built-in",
        );
        let files = [
            ("a.wren", "class B {\n  m { 1 }\n}"),
            (
                "b.wren",
                "import \"./a\" for B\nclass C is B {\n  q { 2 }\n}",
            ),
            (
                "c.wren",
                "import \"./b\" for C\nclass D is C {\n  s { 2 }\n}",
            ),
        ];
        refuses(&files, "m", "q", "'C'");
        refuses(&files, "m", "s", "'D'");
    }

    #[test]
    fn imported_variables_can_hold_objects() {
        let files = [
            (
                "a.wren",
                "class C {\n  construct new() {}\n  get { 1 }\n}\nvar Config = C.new()",
            ),
            ("b.wren", "import \"./a\" for Config\nConfig.get"),
        ];
        let result = renamed(&files, "get", "load").unwrap();
        assert!(result[1].ends_with("Config.load"));
        let reversed = [files[1], files[0]];
        assert_eq!(renamed(&reversed, "get", "load").unwrap()[1], result[0]);

        let missing = [
            files[0],
            ("b.wren", "import \"./gone\" for X\nimport \"./a\"\nX.get"),
        ];
        refuses(&missing, "get", "load", "b.wren");
    }

    #[test]
    fn refuses_static_methods_that_unknown_values_may_have() {
        let class = "class B {\n  construct new() {}\n  static make { 1 }\n}\n";
        for call in ["var K = B\nK.make", "B.new().type.make"] {
            refuses_one(&format!("{class}{call}"), "make", "create", "'make'");
        }
        let both = format!("{class}class D {{\n  make {{ 2 }}\n}}\nFn.new {{|x| x.make }}");
        refuses_one(&both, "make {", "create", "'make'");
        refuses_one(&both, "make { 2", "create", "'make'");
        assert!(renamed_one(&format!("{class}B.make"), "make", "create").is_ok());
    }

    #[test]
    fn finds_the_program_of_imports() {
        let files = [
            ("app/util.wren", "class U {}"),
            ("app/main.wren", "import \"lib/x\"\nimport \"util\""),
            ("app/lib/x.wren", "import \"util\" for U\nU"),
        ];
        let result = renamed(&files, "U", "V").unwrap();
        assert_eq!(result[2], "import \"util\" for V\nV");

        // It is not known which program this belongs to.
        let unknown = [files[0], ("other/y.wren", "import \"util\" for U\nU")];
        refuses(&unknown, "U", "V", "import \"util\"");
        // This could be either.
        let two = [
            files[0],
            files[1],
            files[2],
            ("app/lib/util.wren", "var U = 1"),
        ];
        refuses(&two, "U", "V", "import \"util\"");
        // Local variables do not matter for other files.
        let local = [("app/util.wren", "{\n  var u = 1\n}"), unknown[1]];
        assert!(renamed(&local, "u", "v").is_ok());
    }

    #[test]
    fn refuses_names_that_do_not_compile() {
        assert!(renamed_one("var aa = 1", "aa", "System").is_err());
        assert!(renamed_one("Fn.new { Foo }\nvar Foo = 1", "Foo", "foo").is_err());
        assert!(renamed_one("Fn.new { Foo }\nvar Foo = 1", "Foo", "Bar").is_ok());
        assert!(renamed_one("var Foo = Fn.new { Foo }", "Foo", "foo").is_err());
        assert!(renamed_one("var Foo = 1\nFoo", "Foo", "foo").is_ok());
    }

    #[test]
    fn refuses_files_with_syntax_errors() {
        let broken = "class A {\n  t { this.x = 3\n x = x + 1\n return x }\n  x=(v) {}\n}";
        refuses_one(broken, "x=(", "y", "syntax error");
        let files = [
            ("a.wren", "class A {}\nclass B {}"),
            ("b.wren", "import \"./a\" for A\nvar x = (A"),
        ];
        refuses(&files, "A", "C", "syntax error");
        assert!(renamed(&files, "B", "C").is_ok());
    }

    /// Checks the list against the sources of the built-in modules.
    #[test]
    fn knows_all_methods_of_built_in_classes() {
        let sources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ext/wren/src");
        let read = |path: &str| std::fs::read_to_string(sources.join(path)).unwrap();
        let mut names = std::collections::BTreeSet::new();
        for path in [
            "vm/wren_core.wren",
            "optional/wren_opt_random.wren",
            "optional/wren_opt_meta.wren",
        ] {
            let index = SymbolIndex::build(&parse(&read(path)).module);
            for (id, def) in index.definitions.iter().enumerate() {
                if let Symbol::Instance { .. } = index.symbol_of_definition(id) {
                    names.insert(def.name.clone());
                }
            }
        }
        for line in read("vm/wren_core.c").lines() {
            // PRIMITIVE(vm->listClass, "add(_)", list_add);
            let line = line.trim();
            if line.starts_with("PRIMITIVE(") && !line.contains("->obj.classObj") {
                let signature = line.split('"').nth(1).unwrap_or("");
                let end = signature.find(['(', '=']).unwrap_or(signature.len());
                names.insert(signature[..end].to_string());
            }
        }
        assert!(names.len() > 80, "{names:?}");
        let missing: Vec<_> = names
            .iter()
            .filter(|name| name.starts_with(|c: char| c.is_ascii_alphabetic()))
            .filter(|name| !is_built_in_method(name))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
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
