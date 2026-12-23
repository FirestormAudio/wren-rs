//! Finds the places that belong to a symbol in all files of a program.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use tower_lsp::lsp_types::{Location, Url};
use wren_analyzer::index::{DefId, RefKind, SymKind, Symbol};
use wren_syntax::modules;
use wren_syntax::span::Span;

use crate::document::{DocumentState, DocumentStore};
use crate::imports;
use crate::symbols::span_to_range;

/// A file and the files that are connected to it through imports, in either
/// direction.
pub struct Program {
    /// The first is the file that the program was made for.
    pub files: Vec<File>,
}

pub struct File {
    pub uri: Url,
    pub doc: Arc<DocumentState>,
    /// The files that the imports in `doc.index.imports` refer to.
    imports: Vec<Option<usize>>,
}

/// A place where a symbol is defined or used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// Position in [`Program::files`].
    pub file: usize,
    pub span: Span,
    /// `None` for definitions. Imports are only definitions if the file they
    /// import from is not part of the program, or if they define an alias.
    pub ref_kind: Option<RefKind>,
}

impl Program {
    pub fn new(documents: &DocumentStore, roots: &[Url], uri: &Url) -> Option<Self> {
        let main = documents.get(uri)?;
        let mut all = vec![(uri.clone(), main)];
        all.extend(
            documents
                .all()
                .into_iter()
                .filter(|(other, _)| other != uri),
        );

        // Different URLs can stand for the same file, but module names cannot.
        let mut by_module = HashMap::new();
        for (file, (uri, _)) in all.iter().enumerate() {
            by_module.entry(module_of(uri)).or_insert(file);
        }
        let imports: Vec<Vec<Option<usize>>> = all
            .iter()
            .map(|(uri, doc)| {
                let targets = doc.index.imports.iter().map(|import| {
                    let target = imports::resolve_module(&import.module_name, uri, roots)?;
                    by_module.get(&module_of(&target)).copied()
                });
                targets.collect()
            })
            .collect();

        let mut neighbors = vec![Vec::new(); all.len()];
        for (importer, targets) in imports.iter().enumerate() {
            for &target in targets.iter().flatten() {
                neighbors[importer].push(target);
                neighbors[target].push(importer);
            }
        }
        // The position in `files` of each connected file.
        let mut positions = HashMap::from([(0, 0)]);
        let mut order = vec![0];
        let mut next = 0;
        while let Some(&file) = order.get(next) {
            for &neighbor in &neighbors[file] {
                positions.entry(neighbor).or_insert_with(|| {
                    order.push(neighbor);
                    order.len() - 1
                });
            }
            next += 1;
        }

        let files = order
            .iter()
            .map(|&file| File {
                uri: all[file].0.clone(),
                doc: all[file].1.clone(),
                imports: imports[file]
                    .iter()
                    .map(|target| target.map(|target| positions[&target]))
                    .collect(),
            })
            .collect();
        Some(Self { files })
    }

    pub fn location(&self, place: Place) -> Location {
        let file = &self.files[place.file];
        Location {
            uri: file.uri.clone(),
            range: span_to_range(place.span, &file.doc.source),
        }
    }

    /// The places that belong to the symbol at `offset` in the first file.
    pub fn places_at(&self, offset: usize) -> Vec<Place> {
        let index = &self.files[0].doc.index;
        if let Some(symbol) = index.symbol_at(offset) {
            return self.places_of(0, &symbol);
        }
        // `Name` in `import "module" for Name as Alias` is not in the index.
        for (import, target) in index.imports.iter().zip(&self.files[0].imports) {
            for variable in &import.variables {
                let span = variable.name_span;
                if span.start <= offset && offset < span.end {
                    let origin =
                        target.and_then(|file| Some((file, self.export(file, &variable.name)?)));
                    return origin.map_or(Vec::new(), |(file, id)| {
                        self.places_of(file, &Symbol::Definition(id))
                    });
                }
            }
        }
        Vec::new()
    }

    /// The places that belong to a symbol of the file at position `file`.
    pub fn places_of(&self, file: usize, symbol: &Symbol) -> Vec<Place> {
        let mut places = Vec::new();
        match symbol {
            Symbol::Definition(id) => {
                let (bindings, aliased) = self.bindings(file, *id, false);
                places.extend(aliased);
                for (file, id) in bindings {
                    self.collect(file, &Symbol::Definition(id), &mut places);
                }
            }
            Symbol::Static { class, name, shape } => {
                let index = &self.files[file].doc.index;
                let id = index.definitions.iter().position(|def| {
                    def.name == *class
                        && matches!(def.kind, SymKind::Class | SymKind::ImportedSymbol)
                });
                let bindings = id.map_or(Vec::new(), |id| self.bindings(file, id, true).0);
                let mut classes: HashSet<(usize, String)> = bindings
                    .into_iter()
                    .map(|(file, id)| {
                        let def = &self.files[file].doc.index.definitions[id];
                        (file, def.name.clone())
                    })
                    .collect();
                classes.insert((file, class.clone()));
                for (file, class) in classes {
                    let symbol = Symbol::Static {
                        class,
                        name: name.clone(),
                        shape: *shape,
                    };
                    self.collect(file, &symbol, &mut places);
                }
            }
            Symbol::Instance { .. } => {
                for file in 0..self.files.len() {
                    self.collect(file, symbol, &mut places);
                }
            }
        }
        places.sort_by_key(|place| (place.file, place.span.start));
        places.dedup();
        places
    }

    fn collect(&self, file: usize, symbol: &Symbol, places: &mut Vec<Place>) {
        let occurrences = self.files[file].doc.index.occurrences(symbol);
        places.extend(occurrences.into_iter().map(|occurrence| Place {
            file,
            span: occurrence.span,
            // An import defines the name in its file, but in the program it uses
            // the definition in the other file.
            ref_kind: occurrence.ref_kind.or_else(|| {
                self.is_known_import(file, occurrence.span)
                    .then_some(RefKind::Read)
            }),
        }));
    }

    /// The module variable `name` of a file.
    fn export(&self, file: usize, name: &str) -> Option<DefId> {
        let definitions = &self.files[file].doc.index.definitions;
        definitions
            .iter()
            .position(|def| def.is_module_level && def.name == name)
    }

    /// Whether `span` is a variable that is imported under its own name from
    /// another file of the program.
    fn is_known_import(&self, file: usize, span: Span) -> bool {
        let file = &self.files[file];
        let mut imports = file.doc.index.imports.iter().zip(&file.imports);
        imports.any(|(import, target)| {
            import.variables.iter().any(|variable| {
                variable.name_span == span
                    && target.is_some_and(|target| self.export(target, &variable.name).is_some())
            })
        })
    }

    /// The definitions in all files that stand for the same variable as `id`,
    /// because they import it from each other. They also have the same name,
    /// unless `through_aliases` is set. The second result are the places where
    /// the variable is imported under another name.
    fn bindings(
        &self,
        file: usize,
        id: DefId,
        through_aliases: bool,
    ) -> (Vec<(usize, DefId)>, Vec<Place>) {
        // Each import of a module variable: where it is and what it refers to.
        let mut links = Vec::new();
        for (importer, file) in self.files.iter().enumerate() {
            for (import, target) in file.doc.index.imports.iter().zip(&file.imports) {
                let Some(target) = *target else { continue };
                for variable in &import.variables {
                    let local = variable.alias_span.unwrap_or(variable.name_span);
                    let definitions = &file.doc.index.definitions;
                    let local = definitions.iter().position(|def| def.name_span == local);
                    let origin = self.export(target, &variable.name);
                    if let (Some(local), Some(origin)) = (local, origin) {
                        links.push(((importer, local), (target, origin), variable));
                    }
                }
            }
        }

        let mut aliased = Vec::new();
        let mut found = vec![(file, id)];
        let mut queue = VecDeque::from([(file, id)]);
        while let Some(binding) = queue.pop_front() {
            for (local, origin, variable) in &links {
                let other = if *local == binding {
                    *origin
                } else if *origin == binding {
                    *local
                } else {
                    continue;
                };
                if variable.alias.is_some() && !through_aliases {
                    if *origin == binding {
                        aliased.push(Place {
                            file: local.0,
                            span: variable.name_span,
                            ref_kind: Some(RefKind::Read),
                        });
                    }
                } else if !found.contains(&other) {
                    found.push(other);
                    queue.push_back(other);
                }
            }
        }
        (found, aliased)
    }
}

fn module_of(uri: &Url) -> String {
    let path = uri.to_file_path().ok();
    path.as_deref()
        .and_then(|path| path.to_str())
        .map_or_else(|| uri.to_string(), modules::module_name)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A program with the given files, the first of which is the main one.
    pub fn program(files: &[(&str, &str)]) -> Program {
        let dir = tempfile::tempdir().unwrap();
        let documents = DocumentStore::new();
        let mut main = None;
        for (name, source) in files {
            let path = dir.path().join(name);
            std::fs::write(&path, source).unwrap();
            let uri = Url::from_file_path(path).unwrap();
            documents.open(&uri, (*source).to_string());
            main.get_or_insert(uri);
        }
        Program::new(&documents, &[], &main.unwrap()).unwrap()
    }

    /// Each place as "file:line" for the symbol at `at` in the first file.
    fn places(files: &[(&str, &str)], at: &str) -> Vec<String> {
        let program = program(files);
        let offset = files[0].1.find(at).unwrap();
        let mut places: Vec<String> = program
            .places_at(offset)
            .into_iter()
            .map(|place| program.location(place))
            .map(|location| {
                let file = location.uri.path().rsplit('/').next().unwrap().to_string();
                format!("{file}:{}", location.range.start.line + 1)
            })
            .collect();
        places.sort();
        places
    }

    #[test]
    fn follows_imports_in_both_directions() {
        let a = ("a.wren", "class Foo {\n  static make { 1 }\n}\nFoo.make");
        let b = ("b.wren", "import \"./a\" for Foo\nFoo.make");
        let c = ("c.wren", "import \"./b\" for Foo\nFoo.make");
        let d = ("d.wren", "import \"./a\" for Foo as Bar\nBar.make");
        let unrelated = ("e.wren", "class Foo {\n  static make { 1 }\n}");

        let foo = [
            "a.wren:1", "a.wren:4", "b.wren:1", "b.wren:2", "c.wren:1", "c.wren:2", "d.wren:1",
        ];
        let make = ["a.wren:2", "a.wren:4", "b.wren:2", "c.wren:2", "d.wren:2"];
        for files in [
            [a, b, c, d, unrelated],
            [b, a, c, d, unrelated],
            [c, a, b, d, unrelated],
        ] {
            assert_eq!(places(&files, "Foo"), foo);
            assert_eq!(places(&files, "make"), make);
        }
        let from_alias = [d, a, b, c, unrelated];
        assert_eq!(places(&from_alias, "Foo"), foo);
        assert_eq!(places(&from_alias, "make"), make);
        assert_eq!(places(&from_alias, "Bar"), ["d.wren:1", "d.wren:2"]);
    }

    #[test]
    fn instance_methods_are_found_in_connected_files() {
        let files = [
            ("a.wren", "class Foo {\n  bar() {}\n}"),
            ("b.wren", "import \"./a\"\nFn.new {|x| x.bar() }"),
            ("c.wren", "Fn.new {|x| x.bar() }"),
        ];
        assert_eq!(places(&files, "bar"), ["a.wren:2", "b.wren:2"]);
    }

    #[test]
    fn locals_stay_in_their_file() {
        let files = [
            ("a.wren", "{\n  var x = 1\n  x\n}\nvar x = 2"),
            ("b.wren", "import \"./a\" for x\nx"),
        ];
        assert_eq!(places(&files, "x = 1"), ["a.wren:2", "a.wren:3"]);
        assert_eq!(
            places(&files, "x = 2"),
            ["a.wren:5", "b.wren:1", "b.wren:2"]
        );
    }
}
