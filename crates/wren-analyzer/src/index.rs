//! Symbol index — collects all definitions and references, and resolves which
//! definition each reference refers to.
//!
//! Variables, classes and fields are resolved with the scoping rules of the
//! compiler. Which method a call refers to is only known if the class of the
//! receiver is, for example in `this.method` and `Class.method`. Other calls
//! can be to any method that has the same name and [`Shape`].

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Kind of symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    Class,
    Method,
    Constructor,
    Getter,
    Setter,
    StaticMethod,
    Field,
    StaticField,
    ModuleVariable,
    LocalVariable,
    Parameter,
    LoopVariable,
    Import,
    ImportedSymbol,
}

/// Position of a definition in [`SymbolIndex::definitions`].
pub type DefId = usize;

/// What a method call looks like. Methods with the same name but different
/// shapes are different methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// A getter or setter. These differ, but are used as if they were one thing.
    Property,
    /// A call with this many arguments, including a block argument.
    Call(usize),
}

/// What a method is called on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receiver {
    /// An instance of the class with this definition.
    Instance(DefId),
    /// A class, by the name it has in this file.
    Class(String),
    /// A value that could be anything.
    Unknown,
}

/// A use of a method.
#[derive(Debug, Clone)]
pub struct MemberRef {
    pub shape: Shape,
    pub receiver: Receiver,
}

/// Something that can be referred to, possibly from several files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Symbol {
    /// A variable, class or field, which has exactly one definition.
    Definition(DefId),
    /// A static method or constructor of `class`.
    Static {
        class: String,
        name: String,
        shape: Shape,
    },
    /// The instance methods with this name in all classes. They are one symbol
    /// because calls do not tell which class they are for.
    Instance { name: String, shape: Shape },
}

/// A place where a [`Symbol`] is defined or used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occurrence {
    pub span: Span,
    /// `None` for definitions.
    pub ref_kind: Option<RefKind>,
}

/// A symbol definition.
#[derive(Debug, Clone)]
pub struct SymbolDef {
    /// The symbol name.
    pub name: String,
    /// Kind.
    pub kind: SymKind,
    /// Span of the name / identifier only (for selection).
    pub name_span: Span,
    /// Full span of the defining construct (for range).
    pub full_span: Span,
    /// Signature detail string (e.g. `method(a, b)` or `construct new(x)`).
    pub detail: Option<String>,
    /// Container class name, if inside a class.
    pub container: Option<String>,
    /// Parameter names (for methods/constructors).
    pub params: Vec<String>,
    /// Documentation extracted from preceding comments (future).
    pub doc: Option<String>,
    /// Whether this is foreign.
    pub is_foreign: bool,
    /// Whether this is static.
    pub is_static: bool,
    /// How this is called, if it is a method.
    pub shape: Option<Shape>,
    /// Whether this is visible in the whole module.
    pub is_module_level: bool,
    /// Superclass name (only for `Class` kind).
    pub superclass: Option<String>,
}

impl SymbolDef {
    /// Whether assigning to a property calls this.
    fn is_setter(&self) -> bool {
        self.shape == Some(Shape::Property) && !self.params.is_empty()
    }
}

/// A symbol reference (usage).
#[derive(Debug, Clone)]
pub struct SymbolRef {
    /// Name being referenced.
    pub name: String,
    /// Span of the reference.
    pub span: Span,
    /// Kind of reference.
    pub ref_kind: RefKind,
    /// The definition this refers to, if it is known and in this file.
    pub definition: Option<DefId>,
    /// Set if this is the name of a method.
    pub member: Option<MemberRef>,
}

/// Kind of reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    /// A read / usage.
    Read,
    /// An assignment.
    Write,
}

/// The complete index for a single file.
#[derive(Debug, Clone)]
pub struct SymbolIndex {
    /// All definitions in the file.
    pub definitions: Vec<SymbolDef>,
    /// All references in the file.
    pub references: Vec<SymbolRef>,
    /// Import declarations (module name → span).
    pub imports: Vec<ImportInfo>,
    /// Definitions of names that their scope already has, and the previous one.
    pub(crate) redeclared: Vec<(DefId, DefId)>,
    /// Calls that do not name the method, and so are not references.
    pub super_calls: Vec<SuperCall>,
}

/// A call to the method with the same name in the superclass, as in `super(1)`.
#[derive(Debug, Clone)]
pub struct SuperCall {
    /// The method that contains the call.
    pub method: DefId,
    pub shape: Shape,
}

/// Information about a single import statement.
#[derive(Debug, Clone)]
pub struct ImportInfo {
    pub module_name: String,
    pub module_span: Span,
    pub variables: Vec<ImportVarInfo>,
    pub full_span: Span,
}

/// A single imported variable binding.
#[derive(Debug, Clone)]
pub struct ImportVarInfo {
    pub name: String,
    pub alias: Option<String>,
    pub name_span: Span,
    pub alias_span: Option<Span>,
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

impl SymbolIndex {
    /// Build the index from a parsed module.
    pub fn build(module: &Module) -> Self {
        let mut builder = IndexBuilder::default();
        builder.visit_module(module);
        builder.finish()
    }

    /// Find the definition at a byte offset.
    pub fn definition_at(&self, offset: usize) -> Option<&SymbolDef> {
        self.definitions
            .iter()
            .find(|d| d.name_span.start <= offset && offset < d.name_span.end)
    }

    /// Find the reference at a byte offset.
    pub fn reference_at(&self, offset: usize) -> Option<&SymbolRef> {
        self.references
            .iter()
            .find(|r| r.span.start <= offset && offset < r.span.end)
    }

    /// The definitions that `reference` can refer to. These are several if it is
    /// a method call on an unknown class.
    pub fn definitions_of(&self, reference: &SymbolRef) -> Vec<&SymbolDef> {
        if let Some(id) = reference.definition {
            return alloc::vec![&self.definitions[id]];
        }
        match self.symbol_of(reference) {
            Some(symbol @ Symbol::Instance { .. }) => self
                .definitions
                .iter()
                .enumerate()
                .filter(|(id, _)| self.symbol_of_definition(*id) == symbol)
                .map(|(_, def)| def)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The symbol defined or used at a byte offset. `None` if there is none, or
    /// if it is a variable or class that is not defined in this file.
    pub fn symbol_at(&self, offset: usize) -> Option<Symbol> {
        let contains = |span: Span| span.start <= offset && offset < span.end;
        let definition = self.definitions.iter().position(|d| contains(d.name_span));
        definition
            .map(|id| self.symbol_of_definition(id))
            .or_else(|| self.symbol_of(self.reference_at(offset)?))
    }

    /// The symbol that a definition belongs to.
    pub fn symbol_of_definition(&self, id: DefId) -> Symbol {
        let def = &self.definitions[id];
        let name = def.name.clone();
        match (def.shape, &def.container) {
            (Some(shape), Some(class)) if def.is_static || def.kind == SymKind::Constructor => {
                Symbol::Static {
                    class: class.clone(),
                    name,
                    shape,
                }
            }
            (Some(shape), _) => Symbol::Instance { name, shape },
            (None, _) => Symbol::Definition(id),
        }
    }

    fn symbol_of(&self, reference: &SymbolRef) -> Option<Symbol> {
        if let Some(id) = reference.definition {
            return Some(self.symbol_of_definition(id));
        }
        let member = reference.member.as_ref()?;
        let name = reference.name.clone();
        let shape = member.shape;
        Some(match &member.receiver {
            Receiver::Class(class) => Symbol::Static {
                class: class.clone(),
                name,
                shape,
            },
            Receiver::Instance(_) | Receiver::Unknown => Symbol::Instance { name, shape },
        })
    }

    /// All places in this file where `symbol` is defined or used.
    pub fn occurrences(&self, symbol: &Symbol) -> Vec<Occurrence> {
        let name = match symbol {
            Symbol::Definition(id) => &self.definitions[*id].name,
            Symbol::Static { name, .. } | Symbol::Instance { name, .. } => name,
        };
        let definitions = self.definitions.iter().enumerate();
        let definitions = definitions
            .filter(|(id, def)| def.name == *name && self.symbol_of_definition(*id) == *symbol)
            .map(|(_, def)| Occurrence {
                span: def.name_span,
                ref_kind: None,
            });
        let references = self.references.iter();
        let references = references
            .filter(|reference| {
                reference.name == *name && self.symbol_of(reference).as_ref() == Some(symbol)
            })
            .map(|reference| Occurrence {
                span: reference.span,
                ref_kind: Some(reference.ref_kind),
            });

        let mut all: Vec<_> = definitions.chain(references).collect();
        // Fields are defined by their first use, which is also a reference. The
        // sort is stable, so the definition is the one that stays.
        all.sort_by_key(|occurrence| occurrence.span.start);
        all.dedup_by_key(|occurrence| occurrence.span.start);
        all
    }

    /// Get all completion candidates visible at a byte offset.
    /// Returns definitions that are in scope (simplified: all file-level defs).
    pub fn completion_candidates(&self) -> Vec<&SymbolDef> {
        self.definitions.iter().collect()
    }

    /// Find the innermost method/constructor definition that contains `offset`.
    pub fn method_at(&self, offset: usize) -> Option<&SymbolDef> {
        self.definitions.iter().find(|d| {
            matches!(
                d.kind,
                SymKind::Method
                    | SymKind::Constructor
                    | SymKind::StaticMethod
                    | SymKind::Getter
                    | SymKind::Setter
            ) && d.full_span.start <= offset
                && offset < d.full_span.end
        })
    }

    /// Find class definition by name.
    pub fn find_class(&self, name: &str) -> Option<&SymbolDef> {
        self.definitions
            .iter()
            .find(|d| d.kind == SymKind::Class && d.name == name)
    }

    /// Get all methods for a class (by container name).
    pub fn class_methods(&self, class_name: &str) -> Vec<&SymbolDef> {
        self.definitions
            .iter()
            .filter(|d| d.container.as_deref() == Some(class_name))
            .collect()
    }

    /// Find all classes that directly extend the given class name.
    pub fn subclasses(&self, class_name: &str) -> Vec<&SymbolDef> {
        self.definitions
            .iter()
            .filter(|d| d.kind == SymKind::Class && d.superclass.as_deref() == Some(class_name))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Internal visitor
// ---------------------------------------------------------------------------

/// What a method is called on, before all module variables are known.
enum PendingReceiver {
    Known(Receiver),
    /// A variable, by its position in the references.
    Variable(usize),
}

#[derive(Default)]
struct Scope {
    names: BTreeMap<String, DefId>,
    /// Methods cannot use the local variables around their class.
    is_method: bool,
}

#[derive(Default)]
struct IndexBuilder {
    definitions: Vec<SymbolDef>,
    references: Vec<SymbolRef>,
    imports: Vec<ImportInfo>,
    redeclared: Vec<(DefId, DefId)>,
    /// The scopes of local variables, innermost last.
    scopes: Vec<Scope>,
    module_names: BTreeMap<String, DefId>,
    /// Fields, by the class they are in and their name.
    fields: BTreeMap<(DefId, String), DefId>,
    current_class: Option<DefId>,
    current_method: Option<DefId>,
    super_calls: Vec<SuperCall>,
    in_static_method: bool,
    /// Variables to look up in the module once all of it was visited.
    module_references: Vec<usize>,
    /// Receivers of the references to methods.
    receivers: Vec<(usize, PendingReceiver)>,
}

impl IndexBuilder {
    fn finish(mut self) -> SymbolIndex {
        for &reference in &self.module_references {
            let reference = &mut self.references[reference];
            reference.definition = self.module_names.get(&reference.name).copied();
        }
        for (reference, receiver) in core::mem::take(&mut self.receivers) {
            let receiver = match receiver {
                PendingReceiver::Known(receiver) => receiver,
                PendingReceiver::Variable(variable) => self.receiver_in(variable),
            };
            let definition = self.find_member(&self.references[reference], &receiver);
            let reference = &mut self.references[reference];
            reference.definition = definition;
            if let Some(member) = &mut reference.member {
                member.receiver = receiver;
            }
        }
        SymbolIndex {
            definitions: self.definitions,
            references: self.references,
            imports: self.imports,
            redeclared: self.redeclared,
            super_calls: self.super_calls,
        }
    }

    /// What methods that are called on a variable are called on.
    fn receiver_in(&self, variable: usize) -> Receiver {
        let variable = &self.references[variable];
        let kind = variable.definition.map(|id| self.definitions[id].kind);
        let is_class = match kind {
            Some(SymKind::Class) => true,
            // Imported names and the names of built-in classes.
            Some(SymKind::ImportedSymbol) | None => {
                variable.name.starts_with(|c: char| c.is_ascii_uppercase())
            }
            _ => false,
        };
        if is_class {
            Receiver::Class(variable.name.clone())
        } else {
            Receiver::Unknown
        }
    }

    /// The method that a call refers to, if that is certain.
    fn find_member(&self, reference: &SymbolRef, receiver: &Receiver) -> Option<DefId> {
        let shape = reference.member.as_ref()?.shape;
        let (mut class, is_static) = match receiver {
            Receiver::Instance(class) => (&self.definitions[*class], false),
            Receiver::Class(name) => (self.find_class(name)?, true),
            Receiver::Unknown => return None,
        };
        // The class and its superclasses. The count is a limit for classes that
        // inherit from each other, which is an error.
        for _ in 0..=self.definitions.len() {
            let found = self.definitions.iter().enumerate().filter(|(_, def)| {
                def.container.as_ref() == Some(&class.name)
                    && def.name == reference.name
                    && def.shape == Some(shape)
                    && (def.is_static || def.kind == SymKind::Constructor) == is_static
            });
            // Of a getter and a setter, prefer the one that is used.
            let is_write = reference.ref_kind == RefKind::Write;
            let best = found.min_by_key(|(_, def)| def.is_setter() != is_write);
            if let Some((id, _)) = best {
                return Some(id);
            }
            if is_static {
                // Static methods are not inherited.
                return None;
            }
            class = self.find_class(class.superclass.as_ref()?)?;
        }
        None
    }

    fn find_class(&self, name: &str) -> Option<&SymbolDef> {
        self.definitions
            .iter()
            .find(|def| def.kind == SymKind::Class && def.name == name)
    }

    /// Add a definition that is not a method and has no details.
    fn add_def(&mut self, name: &str, kind: SymKind, name_span: Span, full_span: Span) -> DefId {
        let class = self
            .current_class
            .map(|id| self.definitions[id].name.clone());
        self.definitions.push(SymbolDef {
            name: name.to_owned(),
            kind,
            name_span,
            full_span,
            detail: None,
            container: class,
            params: Vec::new(),
            doc: None,
            is_foreign: false,
            is_static: false,
            shape: None,
            is_module_level: false,
            superclass: None,
        });
        self.definitions.len() - 1
    }

    /// Add a definition of a variable and make it visible in the current scope.
    fn declare(&mut self, name: &str, kind: SymKind, name_span: Span, full_span: Span) -> DefId {
        let id = self.add_def(name, kind, name_span, full_span);
        self.definitions[id].is_module_level = self.scopes.is_empty();
        let names = match self.scopes.last_mut() {
            Some(scope) => &mut scope.names,
            None => &mut self.module_names,
        };
        if let Some(previous) = names.insert(name.to_owned(), id) {
            self.redeclared.push((id, previous));
        }
        id
    }

    fn declare_params<'a>(&mut self, params: impl IntoIterator<Item = &'a Param>) {
        for param in params {
            self.declare(&param.name, SymKind::Parameter, param.span, param.span);
        }
    }

    fn add_ref(&mut self, name: &str, span: Span, ref_kind: RefKind) -> usize {
        self.references.push(SymbolRef {
            name: name.to_owned(),
            span,
            ref_kind,
            definition: None,
            member: None,
        });
        self.references.len() - 1
    }

    fn find_local(&self, name: &str) -> Option<DefId> {
        for scope in self.scopes.iter().rev() {
            if let Some(id) = scope.names.get(name) {
                return Some(*id);
            }
            if scope.is_method {
                break;
            }
        }
        None
    }

    fn add_variable_ref(&mut self, name: &str, span: Span, ref_kind: RefKind) {
        let local = self.find_local(name);
        let is_lowercase = name.starts_with(|c: char| c.is_ascii_lowercase());
        if local.is_none() && is_lowercase && self.current_class.is_some() {
            // Not a variable, but a getter or setter of `this`.
            let receiver = PendingReceiver::Known(self.this_receiver());
            self.add_member_ref(name, span, ref_kind, Shape::Property, receiver);
            return;
        }
        let reference = self.add_ref(name, span, ref_kind);
        self.references[reference].definition = local;
        if local.is_none() {
            self.module_references.push(reference);
        }
    }

    fn add_member_ref(
        &mut self,
        name: &str,
        span: Span,
        ref_kind: RefKind,
        shape: Shape,
        receiver: PendingReceiver,
    ) {
        let reference = self.add_ref(name, span, ref_kind);
        self.references[reference].member = Some(MemberRef {
            shape,
            receiver: Receiver::Unknown,
        });
        self.receivers.push((reference, receiver));
    }

    fn add_field_ref(&mut self, name: &str, kind: SymKind, span: Span, ref_kind: RefKind) {
        let reference = self.add_ref(name, span, ref_kind);
        // Fields are defined by using them.
        let Some(class) = self.current_class else {
            return;
        };
        let key = (class, name.to_owned());
        let id = match self.fields.get(&key) {
            Some(id) => *id,
            None => {
                let id = self.add_def(name, kind, span, span);
                self.definitions[id].is_static = kind == SymKind::StaticField;
                self.fields.insert(key, id);
                id
            }
        };
        self.references[reference].definition = Some(id);
    }

    fn this_receiver(&self) -> Receiver {
        match self.current_class {
            Some(class) if self.in_static_method => {
                Receiver::Class(self.definitions[class].name.clone())
            }
            Some(class) => Receiver::Instance(class),
            None => Receiver::Unknown,
        }
    }

    /// Visit the receiver of a call and find out what it is.
    fn visit_receiver(&mut self, receiver: &Expr) -> PendingReceiver {
        let first = self.references.len();
        self.visit_expr(receiver);
        match &receiver.kind {
            ExprKind::This => PendingReceiver::Known(self.this_receiver()),
            ExprKind::Variable(_) if self.references[first].member.is_none() => {
                PendingReceiver::Variable(first)
            }
            _ => PendingReceiver::Known(Receiver::Unknown),
        }
    }

    fn call_shape(args: Option<&Vec<Expr>>, block_arg: Option<&Expr>) -> Shape {
        match (args, block_arg) {
            (None, None) => Shape::Property,
            (args, block) => Shape::Call(args.map_or(0, Vec::len) + usize::from(block.is_some())),
        }
    }

    fn visit_args(&mut self, args: Option<&Vec<Expr>>, block_arg: Option<&Expr>) {
        for arg in args.into_iter().flatten().chain(block_arg) {
            self.visit_expr(arg);
        }
    }

    fn visit_super(&mut self, call: &SuperExpr) {
        if let Some((method, span)) = &call.method {
            let (ref_kind, shape) = if call.value.is_some() {
                (RefKind::Write, Shape::Property)
            } else {
                let shape = Self::call_shape(call.args.as_ref(), call.block_arg.as_deref());
                (RefKind::Read, shape)
            };
            let superclass = self.current_class.and_then(|class| {
                let name = self.definitions[class].superclass.as_ref()?;
                self.definitions
                    .iter()
                    .position(|def| def.kind == SymKind::Class && def.name == *name)
            });
            let receiver = match superclass {
                // The superclass of all classes of classes.
                _ if self.in_static_method => Receiver::Class("Class".to_owned()),
                Some(superclass) => Receiver::Instance(superclass),
                None => Receiver::Unknown,
            };
            let receiver = PendingReceiver::Known(receiver);
            self.add_member_ref(method, *span, ref_kind, shape, receiver);
        } else if let Some(method) = self.current_method {
            let shape = Self::call_shape(call.args.as_ref(), call.block_arg.as_deref());
            self.super_calls.push(SuperCall { method, shape });
        }
        wren_syntax::visitor::walk_super(self, call);
    }

    fn visit_block(&mut self, block: &BlockExpr) {
        self.scopes.push(Scope::default());
        self.declare_params(&block.params);
        match &block.body {
            BlockBody::Expression(expr) => self.visit_expr(expr),
            BlockBody::Statements(defs) => {
                for def in defs {
                    self.visit_definition(def);
                }
            }
        }
        self.scopes.pop();
    }

    fn method_shape(sig: &MethodSignature) -> Shape {
        match &sig.kind {
            SignatureKind::Getter(_) | SignatureKind::Setter { .. } => Shape::Property,
            _ => Shape::Call(Self::method_params(sig).len()),
        }
    }

    fn method_detail(sig: &MethodSignature, is_static: bool, is_constructor: bool) -> String {
        let prefix = if is_constructor {
            "construct "
        } else if is_static {
            "static "
        } else {
            ""
        };
        match &sig.kind {
            SignatureKind::Getter(name) => format!("{prefix}{name}"),
            SignatureKind::Method { name, params } => {
                let p = params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{prefix}{name}({p})")
            }
            SignatureKind::Setter { name, param } => {
                format!("{prefix}{name}=({0})", param.name)
            }
            SignatureKind::Subscript { params } => {
                let p = params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{prefix}[{p}]")
            }
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => {
                let p = params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{prefix}[{p}]=({0})", value_param.name)
            }
            SignatureKind::Initializer { name, params } => {
                let p = params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("construct {name}({p})")
            }
        }
    }

    fn method_params(sig: &MethodSignature) -> Vec<String> {
        match &sig.kind {
            SignatureKind::Getter(_) => Vec::new(),
            SignatureKind::Method { params, .. }
            | SignatureKind::Initializer { params, .. }
            | SignatureKind::Subscript { params } => {
                params.iter().map(|p| p.name.clone()).collect()
            }
            SignatureKind::Setter { param, .. } => alloc::vec![param.name.clone()],
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => {
                let mut v: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                v.push(value_param.name.clone());
                v
            }
        }
    }

    fn method_name(sig: &MethodSignature) -> &str {
        match &sig.kind {
            SignatureKind::Getter(name)
            | SignatureKind::Method { name, .. }
            | SignatureKind::Setter { name, .. }
            | SignatureKind::Initializer { name, .. } => name.as_str(),
            SignatureKind::Subscript { .. } => "[]",
            SignatureKind::SubscriptSetter { .. } => "[]=",
        }
    }
}

impl SyntaxVisitor for IndexBuilder {
    fn visit_definition(&mut self, def: &Definition) {
        match &def.kind {
            DefinitionKind::Class(class) => self.visit_class(class),
            DefinitionKind::Variable(var) => self.visit_var_decl(var),
            DefinitionKind::Import(import) => self.visit_import(import),
            DefinitionKind::Statement(stmt) => self.visit_stmt(stmt),
        }
    }

    fn visit_var_decl(&mut self, var: &VarDecl) {
        if let Some(init) = &var.initializer {
            self.visit_expr(init);
        }
        let kind = if self.scopes.is_empty() {
            SymKind::ModuleVariable
        } else {
            SymKind::LocalVariable
        };
        self.declare(&var.name, kind, var.name_span, var.span);
    }

    fn visit_import(&mut self, import: &ImportStmt) {
        let mut var_infos = Vec::new();
        for v in &import.variables {
            let local_name = v.alias.as_deref().unwrap_or(&v.name);
            let local_span = v.alias_span.unwrap_or(v.name_span);
            let id = self.declare(local_name, SymKind::ImportedSymbol, local_span, v.span);
            self.definitions[id].detail = Some(format!("from \"{}\"", import.module_name));
            var_infos.push(ImportVarInfo {
                name: v.name.clone(),
                alias: v.alias.clone(),
                name_span: v.name_span,
                alias_span: v.alias_span,
            });
        }
        self.imports.push(ImportInfo {
            module_name: import.module_name.clone(),
            module_span: import.module_span,
            variables: var_infos,
            full_span: import.span,
        });
        // Also register the import itself as a def (for outline purposes)
        self.add_def(
            &import.module_name,
            SymKind::Import,
            import.module_span,
            import.span,
        );
    }

    fn visit_class(&mut self, class: &ClassDecl) {
        let id = self.declare(&class.name, SymKind::Class, class.name_span, class.span);
        self.definitions[id].is_foreign = class.is_foreign;
        if let Some(superclass) = &class.superclass {
            if let ExprKind::Variable(name) = &superclass.kind {
                self.definitions[id].superclass = Some(name.clone());
            }
            self.visit_expr(superclass);
        }

        let outer_class = self.current_class.replace(id);
        for method in &class.methods {
            self.visit_method(method);
        }
        self.current_class = outer_class;
    }

    fn visit_method(&mut self, method: &MethodDef) {
        let signature = &method.signature;
        let name = Self::method_name(signature);
        let kind = if method.is_constructor {
            SymKind::Constructor
        } else if method.is_static {
            SymKind::StaticMethod
        } else {
            match &signature.kind {
                SignatureKind::Getter(_) => SymKind::Getter,
                SignatureKind::Setter { .. } => SymKind::Setter,
                _ => SymKind::Method,
            }
        };

        // Use a name-only span so the semantic token covers just the identifier,
        // not the full signature (e.g. `value` instead of `value=(x)`).
        let start = signature.span.start;
        let name_span = Span::new(start, start + name.len());

        let detail = Self::method_detail(signature, method.is_static, method.is_constructor);
        let id = self.add_def(name, kind, name_span, method.span);
        let def = &mut self.definitions[id];
        def.detail = Some(detail);
        def.params = Self::method_params(signature);
        def.is_foreign = method.is_foreign;
        def.is_static = method.is_static;
        def.shape = Some(Self::method_shape(signature));

        let outer_method = self.current_method.replace(id);
        let outer_static = self.in_static_method;
        self.in_static_method = method.is_static;
        self.scopes.push(Scope {
            is_method: true,
            ..Scope::default()
        });
        match &signature.kind {
            SignatureKind::Method { params, .. }
            | SignatureKind::Initializer { params, .. }
            | SignatureKind::Subscript { params } => self.declare_params(params),
            SignatureKind::Setter { param, .. } => self.declare_params([param]),
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => self.declare_params(params.iter().chain([value_param])),
            SignatureKind::Getter(_) => {}
        }
        match &method.body {
            Some(MethodBody::Block(defs)) => {
                for def in defs {
                    self.visit_definition(def);
                }
            }
            Some(MethodBody::Expression(expr)) => self.visit_expr(expr),
            None => {}
        }
        self.scopes.pop();
        self.in_static_method = outer_static;
        self.current_method = outer_method;
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(defs) => {
                self.scopes.push(Scope::default());
                for def in defs {
                    self.visit_definition(def);
                }
                self.scopes.pop();
            }
            StmtKind::For {
                variable,
                variable_span,
                sequence,
                body,
            } => {
                self.visit_expr(sequence);
                self.scopes.push(Scope::default());
                let kind = SymKind::LoopVariable;
                self.declare(variable, kind, *variable_span, *variable_span);
                self.visit_stmt(body);
                self.scopes.pop();
            }
            _ => wren_syntax::visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Variable(name) => self.add_variable_ref(name, expr.span, RefKind::Read),
            ExprKind::Field(name) => {
                self.add_field_ref(name, SymKind::Field, expr.span, RefKind::Read);
            }
            ExprKind::StaticField(name) => {
                self.add_field_ref(name, SymKind::StaticField, expr.span, RefKind::Read);
            }
            ExprKind::Assign {
                target,
                target_span: span,
                value,
            } => {
                let kind = RefKind::Write;
                match target {
                    AssignTarget::Variable(name) | AssignTarget::ModuleVariable(name) => {
                        self.add_variable_ref(name, *span, kind);
                    }
                    AssignTarget::Field(name) => {
                        self.add_field_ref(name, SymKind::Field, *span, kind);
                    }
                    AssignTarget::StaticField(name) => {
                        self.add_field_ref(name, SymKind::StaticField, *span, kind);
                    }
                }
                self.visit_expr(value);
            }
            ExprKind::DotCall {
                receiver,
                method,
                method_span,
                args,
                block_arg,
            } => {
                let receiver = self.visit_receiver(receiver);
                let shape = Self::call_shape(args.as_ref(), block_arg.as_deref());
                self.add_member_ref(method, *method_span, RefKind::Read, shape, receiver);
                self.visit_args(args.as_ref(), block_arg.as_deref());
            }
            ExprKind::SetterCall {
                receiver,
                name,
                name_span,
                value,
            } => {
                let receiver = self.visit_receiver(receiver);
                let shape = Shape::Property;
                self.add_member_ref(name, *name_span, RefKind::Write, shape, receiver);
                self.visit_expr(value);
            }
            ExprKind::ImplicitThisCall {
                method,
                method_span,
                args,
                block_arg,
            } => {
                let receiver = PendingReceiver::Known(self.this_receiver());
                let shape = Self::call_shape(args.as_ref(), block_arg.as_deref());
                self.add_member_ref(method, *method_span, RefKind::Read, shape, receiver);
                self.visit_args(args.as_ref(), block_arg.as_deref());
            }
            ExprKind::ImplicitThisSetter {
                name,
                name_span,
                value,
            } => {
                self.add_variable_ref(name, *name_span, RefKind::Write);
                self.visit_expr(value);
            }
            ExprKind::BlockArg(block) => self.visit_block(block),
            ExprKind::Super(call) => self.visit_super(call),
            _ => wren_syntax::visitor::walk_expr(self, expr),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(src: &str) -> SymbolIndex {
        let result = wren_syntax::parser::parse(src);
        SymbolIndex::build(&result.module)
    }

    /// The spans in `src` that belong to the symbol at the `nth` place `name` is
    /// in, as line numbers from 1.
    fn lines(src: &str, name: &str, nth: usize) -> Vec<usize> {
        let idx = index(src);
        let (offset, _) = src.match_indices(name).nth(nth).unwrap();
        let symbol = idx.symbol_at(offset).unwrap();
        let line = |at: usize| src[..at].matches('\n').count() + 1;
        idx.occurrences(&symbol)
            .iter()
            .map(|o| line(o.span.start))
            .collect()
    }

    #[test]
    fn locals_are_resolved_by_scope() {
        let src = "var a = 1
{
  a
  var a = a
  a = 2
  Fn.new {|a| a }
}
for (a in a) a
a";
        assert_eq!(lines(src, "a = 1", 0), [1, 3, 4, 8, 9]);
        assert_eq!(lines(src, "a = 2", 0), [4, 5]);
        assert_eq!(lines(src, "a| a", 0), [6, 6]);
        assert_eq!(lines(src, "a in", 0), [8, 8]);
    }

    #[test]
    fn module_variables_can_be_used_before_their_definition() {
        let src = "class A {\n  b { Foo }\n}\nclass Foo {}";
        assert_eq!(lines(src, "Foo", 1), [2, 4]);
    }

    #[test]
    fn lowercase_names_in_classes_are_locals_or_members() {
        let src = "var x = 1
class A {
  x { 2 }
  x=(v) { v }
  get { x }
  set { x = 3 }
  local(x) { x }
  assign(x) {
    x = 4
  }
}
x";
        assert_eq!(lines(src, "x", 0), [1, 12]);
        assert_eq!(lines(src, "x {", 0), [3, 4, 5, 6]);
        assert_eq!(lines(src, "x)", 0), [7, 7]);
        assert_eq!(lines(src, "x)", 1), [8, 9]);
    }

    #[test]
    fn methods_do_not_see_locals_around_their_class() {
        let src = "{\n  var A = 1\n  class B {\n    a { A }\n  }\n}\nvar A = 2";
        assert_eq!(lines(src, "A = 2", 0), [4, 7]);
        assert_eq!(lines(src, "A = 1", 0), [2]);
    }

    #[test]
    fn members_with_other_shapes_or_classes_are_different() {
        let src = "class A {
  construct new() {}
  foo(a) { foo(a, 1) }
  foo(a, b) { this.foo(a) }
  static foo(a) { foo(a) }
}
class B {
  construct new() {}
  foo(a) {}
}
A.new().foo(1)
A.foo(1)
B.new()
Other.foo(1)";
        // Instance methods of all classes, since receivers are not known.
        assert_eq!(lines(src, "foo(a)", 0), [3, 4, 9, 11]);
        assert_eq!(lines(src, "foo(a, b)", 0), [3, 4]);
        assert_eq!(lines(src, "foo(a)", 2), [5, 5, 12]);
        assert_eq!(lines(src, "new()", 0), [2, 11]);
        assert_eq!(lines(src, "new()", 1), [8, 13]);
    }

    #[test]
    fn inherited_and_super_calls_find_the_definition() {
        let src = "class A {
  foo { 1 }
}
class B is A {
  foo { super.foo }
  bar { baz }
}
class C is B {
  qux { foo }
}";
        let idx = index(src);
        let defined_on = |nth: usize| {
            let (offset, _) = src.match_indices("foo").nth(nth).unwrap();
            let defs = idx.definitions_of(idx.reference_at(offset).unwrap());
            assert_eq!(defs.len(), 1);
            defs[0].container.clone().unwrap()
        };
        assert_eq!(defined_on(2), "A");
        assert_eq!(defined_on(3), "B");
        let baz = idx.reference_at(src.find("baz").unwrap()).unwrap();
        assert!(idx.definitions_of(baz).is_empty());
    }

    #[test]
    fn classes_that_inherit_from_each_other_end() {
        index("class A is B {\n  a { b }\n}\nclass B is A {}");
    }

    #[test]
    fn fields_belong_to_their_class() {
        let src = "class A {
  a { _x = 1 }
  b { _x }
}
class B {
  a { _x }
}";
        assert_eq!(lines(src, "_x", 1), [2, 3]);
        assert_eq!(lines(src, "_x", 2), [6]);
    }

    #[test]
    fn test_import() {
        let idx = index("import \"math\" for Math");
        assert!(!idx.imports.is_empty());
        assert_eq!(idx.imports[0].module_name, "math");
    }

    #[test]
    fn test_field_tracking() {
        let idx = index("class Foo {\n  bar { _x }\n  baz=(v) { _x = v }\n}");
        let field_defs: Vec<_> = idx
            .definitions
            .iter()
            .filter(|d| d.kind == SymKind::Field)
            .collect();
        assert!(!field_defs.is_empty());
    }

    #[test]
    fn test_definition_at() {
        let src = "var hello = 42";
        let idx = index(src);
        // "hello" starts at byte 4
        let def = idx.definition_at(4);
        assert!(def.is_some());
        assert_eq!(def.unwrap().name, "hello");
    }
}
