//! Symbol index — collects all definitions and references for IDE features.
//!
//! The [`SymbolIndex`] is built from a parsed AST and provides:
//! - Go to definition
//! - Find all references
//! - Hover info
//! - Completion candidates
//! - Signature help

use alloc::borrow::ToOwned;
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
    /// Superclass name (only for `Class` kind).
    pub superclass: Option<String>,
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
        let mut builder = IndexBuilder::new();
        builder.visit_module(module);
        SymbolIndex {
            definitions: builder.definitions,
            references: builder.references,
            imports: builder.imports,
        }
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

    /// Find the definition of a name.
    pub fn find_definition(&self, name: &str) -> Option<&SymbolDef> {
        self.definitions.iter().find(|d| d.name == name)
    }

    /// Find all definitions of a name (there may be overloaded methods).
    pub fn find_definitions(&self, name: &str) -> Vec<&SymbolDef> {
        self.definitions.iter().filter(|d| d.name == name).collect()
    }

    /// Find all references to a name.
    pub fn find_references(&self, name: &str) -> Vec<&SymbolRef> {
        self.references.iter().filter(|r| r.name == name).collect()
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

struct IndexBuilder {
    definitions: Vec<SymbolDef>,
    references: Vec<SymbolRef>,
    imports: Vec<ImportInfo>,
    current_class: Option<String>,
    scope_depth: usize,
}

impl IndexBuilder {
    fn new() -> Self {
        Self {
            definitions: Vec::new(),
            references: Vec::new(),
            imports: Vec::new(),
            current_class: None,
            scope_depth: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_def(
        &mut self,
        name: &str,
        kind: SymKind,
        name_span: Span,
        full_span: Span,
        detail: Option<String>,
        params: Vec<String>,
        is_foreign: bool,
        is_static: bool,
    ) {
        self.definitions.push(SymbolDef {
            name: name.to_owned(),
            kind,
            name_span,
            full_span,
            detail,
            container: self.current_class.clone(),
            params,
            doc: None,
            is_foreign,
            is_static,
            superclass: None,
        });
    }

    fn add_ref(&mut self, name: &str, span: Span, ref_kind: RefKind) {
        self.references.push(SymbolRef {
            name: name.to_owned(),
            span,
            ref_kind,
        });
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
            DefinitionKind::Class(class) => {
                self.add_def(
                    &class.name,
                    SymKind::Class,
                    class.name_span,
                    class.span,
                    None,
                    Vec::new(),
                    class.is_foreign,
                    false,
                );
                self.visit_class(class);
            }
            DefinitionKind::Variable(var) => {
                if let Some(init) = &var.initializer {
                    self.visit_expr(init);
                }
                let kind = if self.scope_depth > 0 {
                    SymKind::LocalVariable
                } else {
                    SymKind::ModuleVariable
                };
                self.add_def(
                    &var.name,
                    kind,
                    var.name_span,
                    var.span,
                    None,
                    Vec::new(),
                    false,
                    false,
                );
            }
            DefinitionKind::Import(import) => {
                self.visit_import(import);
            }
            DefinitionKind::Statement(stmt) => {
                self.visit_stmt(stmt);
            }
        }
    }

    fn visit_import(&mut self, import: &ImportStmt) {
        let mut var_infos = Vec::new();
        for v in &import.variables {
            let local_name = v.alias.as_deref().unwrap_or(&v.name);
            let local_span = v.alias_span.unwrap_or(v.name_span);
            self.add_def(
                local_name,
                SymKind::ImportedSymbol,
                local_span,
                v.span,
                Some(format!("from \"{}\"", import.module_name)),
                Vec::new(),
                false,
                false,
            );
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
            None,
            Vec::new(),
            false,
            false,
        );
    }

    fn visit_class(&mut self, class: &ClassDecl) {
        // Record superclass name on the class definition we just pushed
        if let Some(superclass_expr) = &class.superclass {
            if let ExprKind::Variable(sc_name) = &superclass_expr.kind {
                if let Some(class_def) = self
                    .definitions
                    .iter_mut()
                    .rev()
                    .find(|d| d.kind == SymKind::Class && d.name == class.name)
                {
                    class_def.superclass = Some(sc_name.clone());
                }
            }
        }

        let saved = self.current_class.take();
        self.current_class = Some(class.name.clone());
        if let Some(superclass) = &class.superclass {
            self.visit_expr(superclass);
        }
        for method in &class.methods {
            self.visit_method(method);
        }
        self.current_class = saved;
    }

    fn visit_method(&mut self, method: &MethodDef) {
        let name = Self::method_name(&method.signature);
        let detail =
            Self::method_detail(&method.signature, method.is_static, method.is_constructor);
        let params = Self::method_params(&method.signature);

        let kind = if method.is_constructor {
            SymKind::Constructor
        } else if method.is_static {
            SymKind::StaticMethod
        } else {
            match &method.signature.kind {
                SignatureKind::Getter(_) => SymKind::Getter,
                SignatureKind::Setter { .. } | SignatureKind::SubscriptSetter { .. } => {
                    SymKind::Method
                }
                _ => SymKind::Method,
            }
        };

        // Use a name-only span so the semantic token covers just the identifier,
        // not the full signature (e.g. `value` instead of `value=(x)`).
        let name_span = Span::new(
            method.signature.span.start,
            method.signature.span.start + name.len(),
        );

        self.add_def(
            name,
            kind,
            name_span,
            method.span,
            Some(detail),
            params,
            method.is_foreign,
            method.is_static,
        );

        // Register parameters as definitions
        self.scope_depth += 1;
        match &method.signature.kind {
            SignatureKind::Method { params, .. }
            | SignatureKind::Initializer { params, .. }
            | SignatureKind::Subscript { params } => {
                for p in params {
                    self.add_def(
                        &p.name,
                        SymKind::Parameter,
                        p.span,
                        p.span,
                        None,
                        Vec::new(),
                        false,
                        false,
                    );
                }
            }
            SignatureKind::Setter { param, .. } => {
                self.add_def(
                    &param.name,
                    SymKind::Parameter,
                    param.span,
                    param.span,
                    None,
                    Vec::new(),
                    false,
                    false,
                );
            }
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => {
                for p in params {
                    self.add_def(
                        &p.name,
                        SymKind::Parameter,
                        p.span,
                        p.span,
                        None,
                        Vec::new(),
                        false,
                        false,
                    );
                }
                self.add_def(
                    &value_param.name,
                    SymKind::Parameter,
                    value_param.span,
                    value_param.span,
                    None,
                    Vec::new(),
                    false,
                    false,
                );
            }
            SignatureKind::Getter(_) => {}
        }

        if let Some(body) = &method.body {
            match body {
                MethodBody::Block(defs) => {
                    for def in defs {
                        self.visit_definition(def);
                    }
                }
                MethodBody::Expression(expr) => {
                    self.visit_expr(expr);
                }
            }
        }
        self.scope_depth -= 1;
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(defs) => {
                self.scope_depth += 1;
                for def in defs {
                    self.visit_definition(def);
                }
                self.scope_depth -= 1;
            }
            StmtKind::For {
                variable,
                variable_span,
                sequence,
                body,
            } => {
                self.visit_expr(sequence);
                self.scope_depth += 1;
                self.add_def(
                    variable,
                    SymKind::LoopVariable,
                    *variable_span,
                    *variable_span,
                    None,
                    Vec::new(),
                    false,
                    false,
                );
                self.visit_stmt(body);
                self.scope_depth -= 1;
            }
            _ => {
                wren_syntax::visitor::walk_stmt(self, stmt);
            }
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Variable(name) => {
                self.add_ref(name, expr.span, RefKind::Read);
            }
            ExprKind::Field(name) => {
                self.add_ref(name, expr.span, RefKind::Read);
                // Also register as a definition (field declarations are implicit)
                if self.definitions.iter().all(|d| {
                    !(d.kind == SymKind::Field
                        && d.name == *name
                        && d.container == self.current_class)
                }) {
                    self.add_def(
                        name,
                        SymKind::Field,
                        expr.span,
                        expr.span,
                        None,
                        Vec::new(),
                        false,
                        false,
                    );
                }
            }
            ExprKind::StaticField(name) => {
                self.add_ref(name, expr.span, RefKind::Read);
                if self.definitions.iter().all(|d| {
                    !(d.kind == SymKind::StaticField
                        && d.name == *name
                        && d.container == self.current_class)
                }) {
                    self.add_def(
                        name,
                        SymKind::StaticField,
                        expr.span,
                        expr.span,
                        None,
                        Vec::new(),
                        false,
                        true,
                    );
                }
            }
            ExprKind::Assign {
                target,
                target_span,
                value,
            } => {
                match target {
                    AssignTarget::Variable(name) | AssignTarget::ModuleVariable(name) => {
                        self.add_ref(name, *target_span, RefKind::Write);
                    }
                    AssignTarget::Field(name) | AssignTarget::StaticField(name) => {
                        self.add_ref(name, *target_span, RefKind::Write);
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
                self.visit_expr(receiver);
                self.add_ref(method, *method_span, RefKind::Read);
                if let Some(args) = args {
                    for a in args {
                        self.visit_expr(a);
                    }
                }
                if let Some(block) = block_arg {
                    self.visit_expr(block);
                }
            }
            ExprKind::SetterCall {
                receiver,
                name,
                name_span,
                value,
            } => {
                self.visit_expr(receiver);
                self.add_ref(name, *name_span, RefKind::Write);
                self.visit_expr(value);
            }
            ExprKind::ImplicitThisCall {
                method,
                method_span,
                args,
                block_arg,
            } => {
                self.add_ref(method, *method_span, RefKind::Read);
                if let Some(args) = args {
                    for a in args {
                        self.visit_expr(a);
                    }
                }
                if let Some(block) = block_arg {
                    self.visit_expr(block);
                }
            }
            ExprKind::ImplicitThisSetter {
                name,
                name_span,
                value,
            } => {
                self.add_ref(name, *name_span, RefKind::Write);
                self.visit_expr(value);
            }
            ExprKind::BlockArg(block) => {
                self.scope_depth += 1;
                for p in &block.params {
                    self.add_def(
                        &p.name,
                        SymKind::Parameter,
                        p.span,
                        p.span,
                        None,
                        Vec::new(),
                        false,
                        false,
                    );
                }
                match &block.body {
                    BlockBody::Expression(e) => self.visit_expr(e),
                    BlockBody::Statements(defs) => {
                        for def in defs {
                            self.visit_definition(def);
                        }
                    }
                }
                self.scope_depth -= 1;
            }
            ExprKind::Super(call) => {
                if let Some((method, span)) = &call.method {
                    let kind = if call.value.is_some() {
                        RefKind::Write
                    } else {
                        RefKind::Read
                    };
                    self.add_ref(method, *span, kind);
                }
                wren_syntax::visitor::walk_super(self, call);
            }
            _ => {
                wren_syntax::visitor::walk_expr(self, expr);
            }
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

    #[test]
    fn test_class_and_methods() {
        let idx = index("class Foo {\n  bar(x) { x }\n  static baz { 1 }\n}");
        assert!(idx.find_definition("Foo").is_some());
        let methods = idx.class_methods("Foo");
        assert!(methods.len() >= 2);
    }

    #[test]
    fn test_variable_defs_and_refs() {
        let idx = index("var x = 1\nvar y = x + 2");
        assert!(idx.find_definition("x").is_some());
        assert!(idx.find_definition("y").is_some());
        let refs = idx.find_references("x");
        assert!(!refs.is_empty());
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
