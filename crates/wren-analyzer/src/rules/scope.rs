//! Pass 1: Scope / name resolution + unused symbol detection.

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::scope::{SymbolKind, SymbolTable};
use crate::{AnalyzerDiagnostic, RelatedInfo};

pub(crate) struct ScopeChecker {
    symbols: SymbolTable,
    diagnostics: Vec<AnalyzerDiagnostic>,
    in_class: bool,
}

impl ScopeChecker {
    pub(crate) fn new() -> Self {
        Self {
            symbols: SymbolTable::new(),
            diagnostics: Vec::new(),
            in_class: false,
        }
    }

    pub(crate) fn finish(mut self) -> Vec<AnalyzerDiagnostic> {
        // Check module-level scope for unused variables
        let symbols = self.symbols.pop_scope();
        for sym in symbols {
            if !sym.used && !sym.name.starts_with('_') {
                match sym.kind {
                    SymbolKind::ModuleVariable => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: format!("Module variable '{}' is never used", sym.name),
                            span: sym.def_span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    SymbolKind::Import => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: format!("Import '{}' is never used", sym.name),
                            span: sym.def_span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    _ => {}
                }
            }
        }
        self.diagnostics
    }

    /// Check unused locals at scope exit and emit warnings.
    fn check_unused_in_scope(&mut self) {
        let symbols = self.symbols.pop_scope();
        for sym in symbols {
            if !sym.used && !sym.name.starts_with('_') {
                match sym.kind {
                    SymbolKind::Local => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: format!("Local variable '{}' is never used", sym.name),
                            span: sym.def_span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    SymbolKind::Parameter => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: format!("Parameter '{}' is never used", sym.name),
                            span: sym.def_span,
                            severity: Severity::Hint,
                            related: None,
                        });
                    }
                    SymbolKind::LoopVariable => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: format!("Loop variable '{}' is never used", sym.name),
                            span: sym.def_span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    fn declare_var(&mut self, name: &str, span: Span, kind: SymbolKind) {
        if let Some(prev) = self.symbols.declare(name.to_string(), span, kind) {
            if self.symbols.depth() > 1 || kind == SymbolKind::Local {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!("Variable '{name}' is already declared in this scope"),
                    span,
                    severity: Severity::Error,
                    related: Some(RelatedInfo {
                        message: "Previously declared here".to_string(),
                        span: prev.def_span,
                    }),
                });
            }
        }
    }
}

impl SyntaxVisitor for ScopeChecker {
    fn visit_definition(&mut self, def: &Definition) {
        match &def.kind {
            DefinitionKind::Variable(var) => {
                // Visit initializer first
                if let Some(init) = &var.initializer {
                    self.visit_expr(init);
                }
                let kind = if self.symbols.depth() > 1 {
                    SymbolKind::Local
                } else {
                    SymbolKind::ModuleVariable
                };
                self.declare_var(&var.name, var.name_span, kind);
            }
            DefinitionKind::Class(class) => {
                self.declare_var(&class.name, class.name_span, SymbolKind::Class);
                self.visit_class(class);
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
        for var in &import.variables {
            let name = var.alias.as_deref().unwrap_or(&var.name);
            let span = var.alias_span.unwrap_or(var.name_span);
            self.declare_var(name, span, SymbolKind::Import);
        }
    }

    fn visit_class(&mut self, class: &ClassDecl) {
        let saved = self.in_class;
        self.in_class = true;
        if let Some(superclass) = &class.superclass {
            self.visit_expr(superclass);
        }
        for method in &class.methods {
            self.visit_method(method);
        }
        self.in_class = saved;
    }

    fn visit_method(&mut self, method: &MethodDef) {
        self.symbols.push_scope();

        // Declare parameters
        match &method.signature.kind {
            SignatureKind::Method { params, .. }
            | SignatureKind::Initializer { params, .. }
            | SignatureKind::Subscript { params } => {
                for p in params {
                    self.declare_var(&p.name, p.span, SymbolKind::Parameter);
                }
            }
            SignatureKind::Setter { param, .. } => {
                self.declare_var(&param.name, param.span, SymbolKind::Parameter);
            }
            SignatureKind::SubscriptSetter {
                params,
                value_param,
            } => {
                for p in params {
                    self.declare_var(&p.name, p.span, SymbolKind::Parameter);
                }
                self.declare_var(&value_param.name, value_param.span, SymbolKind::Parameter);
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

        self.check_unused_in_scope();
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(defs) => {
                self.symbols.push_scope();
                for def in defs {
                    self.visit_definition(def);
                }
                self.check_unused_in_scope();
            }
            StmtKind::For {
                variable,
                variable_span,
                sequence,
                body,
            } => {
                self.visit_expr(sequence);
                self.symbols.push_scope();
                self.declare_var(variable, *variable_span, SymbolKind::LoopVariable);
                self.visit_stmt(body);
                self.check_unused_in_scope();
            }
            _ => {
                wren_syntax::visitor::walk_stmt(self, stmt);
            }
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Variable(name) => {
                self.symbols.mark_used(name);
            }
            ExprKind::Assign {
                target: AssignTarget::Variable(name),
                value,
                ..
            } => {
                self.symbols.mark_used(name);
                self.visit_expr(value);
            }
            ExprKind::BlockArg(block) => {
                self.symbols.push_scope();
                for p in &block.params {
                    self.declare_var(&p.name, p.span, SymbolKind::Parameter);
                }
                match &block.body {
                    BlockBody::Expression(e) => self.visit_expr(e),
                    BlockBody::Statements(defs) => {
                        for def in defs {
                            self.visit_definition(def);
                        }
                    }
                }
                self.check_unused_in_scope();
            }
            _ => {
                wren_syntax::visitor::walk_expr(self, expr);
            }
        }
    }
}
