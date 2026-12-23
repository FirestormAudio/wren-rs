//! Finds the places that belong to a symbol in all files of a program.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use tower_lsp::lsp_types::{Location, Url};
use wren_analyzer::index::{DefId, Receiver, RefKind, Shape, SymKind, Symbol};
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
    /// Imports in the whole workspace that could refer to several files or were
    /// not found, although the name does not say where the file must be.
    pub uncertain_imports: Vec<(Url, String)>,
}

/// What the name of a class in a file stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassName {
    /// The class with this definition in the file at this position.
    Class(usize, DefId),
    BuiltIn,
    /// A variable, whose value is not known.
    Variable,
    /// Something imported from a file that was not found.
    Unknown,
}

/// A method, or all instance methods with the same name and shape.
#[derive(Debug, Clone)]
pub struct Method {
    pub name: String,
    pub shape: Shape,
    /// The class, if this is a static method or constructor.
    pub class: Option<ClassName>,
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
        let mut imports: Vec<Vec<Option<usize>>> = all
            .iter()
            .map(|(uri, doc)| {
                let targets = doc.index.imports.iter().map(|import| {
                    let target = imports::resolve_module(&import.module_name, uri, roots)?;
                    by_module.get(&module_of(&target)).copied()
                });
                targets.collect()
            })
            .collect();

        // Imports that are relative to the program can only be found once it is
        // known which files import the one they are in.
        let depends_on_program: Vec<(usize, usize)> = all
            .iter()
            .enumerate()
            .flat_map(|(file, (_, doc))| {
                let imports = doc.index.imports.iter().enumerate();
                imports
                    .filter(|(_, import)| modules::depends_on_program(&import.module_name))
                    .map(move |(import, _)| (file, import))
            })
            .collect();
        let mut uncertain_imports = Vec::new();
        let mut changed = !depends_on_program.is_empty();
        while changed {
            changed = false;
            uncertain_imports.clear();
            for &(file, import) in &depends_on_program {
                let (uri, doc) = &all[file];
                let name = &doc.index.imports[import].module_name;
                let mut targets: Vec<usize> = Vec::new();
                targets.extend(imports[file][import]);
                for program in importers(&imports, file) {
                    let program = module_of(&all[program].0);
                    let module = modules::resolve_import(&program, &module_of(uri), name);
                    if let Some(&target) = by_module.get(&module) {
                        if !targets.contains(&target) {
                            targets.push(target);
                        }
                    }
                }
                if imports[file][import].is_none() && !targets.is_empty() {
                    imports[file][import] = Some(targets[0]);
                    changed = true;
                }
                if targets.len() != 1 {
                    uncertain_imports.push((uri.clone(), name.clone()));
                }
            }
        }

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
        Some(Self {
            files,
            uncertain_imports,
        })
    }

    pub fn location(&self, place: Place) -> Location {
        let file = &self.files[place.file];
        Location {
            uri: file.uri.clone(),
            range: span_to_range(place.span, &file.doc.source),
        }
    }

    /// What `name` stands for where the file at position `file` uses it as a
    /// class.
    pub fn class_named(&self, file: usize, name: &str) -> ClassName {
        let index = &self.files[file].doc.index;
        let is_class = |kind| matches!(kind, SymKind::Class | SymKind::ImportedSymbol);
        let mut definitions = index.definitions.iter();
        let Some(id) = definitions.position(|def| def.name == name && is_class(def.kind)) else {
            let is_defined = index
                .definitions
                .iter()
                .any(|def| def.name == name && def.shape.is_none());
            return if is_defined || !wren_analyzer::CORE_CLASSES.contains(&name) {
                ClassName::Variable
            } else {
                ClassName::BuiltIn
            };
        };
        // Files can import from each other in a circle.
        let mut current = (file, id);
        for _ in 0..=self.files.len() {
            let (file, id) = current;
            let def = &self.files[file].doc.index.definitions[id];
            match def.kind {
                SymKind::Class => return ClassName::Class(file, id),
                SymKind::ImportedSymbol => match self.origin(file, id) {
                    Ok(origin) => current = origin,
                    Err(class) => return class,
                },
                _ => return ClassName::Variable,
            }
        }
        ClassName::Unknown
    }

    /// The definition in another file that an imported variable refers to.
    fn origin(&self, file: usize, id: DefId) -> Result<(usize, DefId), ClassName> {
        let span = self.files[file].doc.index.definitions[id].name_span;
        let imports = &self.files[file].doc.index.imports;
        for (import, target) in imports.iter().zip(&self.files[file].imports) {
            for variable in &import.variables {
                if variable.alias_span.unwrap_or(variable.name_span) != span {
                    continue;
                }
                if modules::BUILT_IN.contains(&import.module_name.as_str()) {
                    return Err(ClassName::BuiltIn);
                }
                let origin = target.and_then(|to| Some((to, self.export(to, &variable.name)?)));
                return origin.ok_or(ClassName::Unknown);
            }
        }
        Err(ClassName::Unknown)
    }

    /// The superclasses of a class, starting with its own. Ends with one that is
    /// not known or built in, unless that is `Object`, which all have.
    pub fn ancestors(&self, class: &ClassName) -> Vec<ClassName> {
        let mut ancestors = Vec::new();
        let mut current = class.clone();
        while let ClassName::Class(file, id) = current {
            let def = &self.files[file].doc.index.definitions[id];
            let Some(superclass) = &def.superclass else {
                break;
            };
            current = self.class_named(file, superclass);
            if ancestors.contains(&current) || superclass == "Object" {
                break;
            }
            ancestors.push(current.clone());
        }
        ancestors
    }

    pub fn is_subclass(&self, class: &ClassName, of: &ClassName) -> bool {
        self.ancestors(class).contains(of)
    }

    /// The method that is defined or called at `offset` in the first file.
    pub fn method_at(&self, offset: usize) -> Option<Method> {
        let symbol = self.files[0].doc.index.symbol_at(offset)?;
        match self.with_known_class(0, symbol) {
            Symbol::Static { class, name, shape } => Some(Method {
                name,
                shape,
                class: Some(self.class_named(0, &class)),
            }),
            Symbol::Instance { name, shape } => Some(Method {
                name,
                shape,
                class: None,
            }),
            Symbol::Definition(_) => None,
        }
    }

    /// The index takes imported names that look like one for a class. Correct
    /// that if it is a variable.
    fn with_known_class(&self, file: usize, symbol: Symbol) -> Symbol {
        match symbol {
            Symbol::Static { class, name, shape }
                if self.class_named(file, &class) == ClassName::Variable =>
            {
                Symbol::Instance { name, shape }
            }
            symbol => symbol,
        }
    }

    /// Whether other files can import what is defined at `place`.
    pub fn is_visible_in_other_files(&self, place: Place) -> bool {
        let definitions = &self.files[place.file].doc.index.definitions;
        definitions
            .iter()
            .any(|def| def.name_span == place.span && def.is_module_level)
    }

    /// The places that belong to the symbol at `offset` in the first file.
    pub fn places_at(&self, offset: usize) -> Vec<Place> {
        let index = &self.files[0].doc.index;
        if let Some(symbol) = index.symbol_at(offset) {
            return self.places_of(0, &self.with_known_class(0, symbol));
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
                    self.collect_calls_on_variables(file, symbol, &mut places);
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

    /// Add the calls of an instance method that the index takes for calls of a
    /// static one.
    fn collect_calls_on_variables(&self, file: usize, symbol: &Symbol, places: &mut Vec<Place>) {
        for reference in &self.files[file].doc.index.references {
            let Some(member) = &reference.member else {
                continue;
            };
            let Receiver::Class(class) = &member.receiver else {
                continue;
            };
            let call = Symbol::Static {
                class: class.clone(),
                name: reference.name.clone(),
                shape: member.shape,
            };
            if self.with_known_class(file, call) == *symbol {
                places.push(Place {
                    file,
                    span: reference.span,
                    ref_kind: Some(reference.ref_kind),
                });
            }
        }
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

/// The files that import `file`, directly or through others.
fn importers(imports: &[Vec<Option<usize>>], file: usize) -> Vec<usize> {
    let mut found = Vec::new();
    let mut queue = VecDeque::from([file]);
    while let Some(target) = queue.pop_front() {
        for (importer, targets) in imports.iter().enumerate() {
            if targets.contains(&Some(target)) && !found.contains(&importer) {
                found.push(importer);
                queue.push_back(importer);
            }
        }
    }
    found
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
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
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
