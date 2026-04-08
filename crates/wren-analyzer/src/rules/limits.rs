//! Pass 4: Limit enforcement (param count, name lengths, scope size, block arg params).

use alloc::format;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::AnalyzerDiagnostic;

use super::{MAX_LOCALS, MAX_METHOD_NAME, MAX_PARAMETERS, MAX_VARIABLE_NAME};

pub(crate) struct LimitChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
    local_count: usize,
    scope_stack: Vec<usize>,
}

impl LimitChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            local_count: 0,
            scope_stack: Vec::new(),
        }
    }

    fn push_scope(&mut self) {
        self.scope_stack.push(self.local_count);
    }

    fn pop_scope(&mut self) {
        if let Some(saved) = self.scope_stack.pop() {
            self.local_count = saved;
        }
    }

    fn count_local(&mut self, span: Span) {
        self.local_count += 1;
        if self.local_count > MAX_LOCALS {
            self.diagnostics.push(AnalyzerDiagnostic {
                message: format!("Cannot declare more than {MAX_LOCALS} variables in one scope",),
                span,
                severity: Severity::Error,
                related: None,
            });
        }
    }

    fn check_name_length(&mut self, name: &str, span: Span, kind: &str) {
        if name.len() > MAX_VARIABLE_NAME {
            self.diagnostics.push(AnalyzerDiagnostic {
                message: format!(
                    "{kind} name cannot be longer than {MAX_VARIABLE_NAME} characters",
                ),
                span,
                severity: Severity::Error,
                related: None,
            });
        }
    }

    fn check_param_count(&mut self, params: &[Param], span: Span) {
        if params.len() > MAX_PARAMETERS {
            self.diagnostics.push(AnalyzerDiagnostic {
                message: format!("Methods cannot have more than {MAX_PARAMETERS} parameters",),
                span,
                severity: Severity::Error,
                related: None,
            });
        }
    }
}

impl SyntaxVisitor for LimitChecker {
    fn visit_definition(&mut self, def: &Definition) {
        match &def.kind {
            DefinitionKind::Variable(var) => {
                self.check_name_length(&var.name, var.name_span, "Variable");
                // Count as a local if we're inside a scope
                if !self.scope_stack.is_empty() {
                    self.count_local(var.name_span);
                }
                if let Some(init) = &var.initializer {
                    self.visit_expr(init);
                }
            }
            DefinitionKind::Class(class) => {
                self.visit_class(class);
            }
            DefinitionKind::Import(_) => {}
            DefinitionKind::Statement(stmt) => {
                self.visit_stmt(stmt);
            }
        }
    }

    fn visit_class(&mut self, class: &ClassDecl) {
        self.check_name_length(&class.name, class.name_span, "Class");
        for method in &class.methods {
            self.visit_method(method);
        }
    }

    fn visit_method(&mut self, method: &MethodDef) {
        // Check method name length
        let method_name = match &method.signature.kind {
            SignatureKind::Getter(name)
            | SignatureKind::Method { name, .. }
            | SignatureKind::Setter { name, .. }
            | SignatureKind::Initializer { name, .. } => Some(name.as_str()),
            SignatureKind::Subscript { .. } | SignatureKind::SubscriptSetter { .. } => None,
        };
        if let Some(name) = method_name {
            if name.len() > MAX_METHOD_NAME {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Method name cannot be longer than {MAX_METHOD_NAME} characters",
                    ),
                    span: method.signature.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
        }

        // Check parameter count
        match &method.signature.kind {
            SignatureKind::Method { params, .. }
            | SignatureKind::Initializer { params, .. }
            | SignatureKind::Subscript { params } => {
                self.check_param_count(params, method.signature.span);
            }
            SignatureKind::SubscriptSetter { params, .. } => {
                // params + value_param
                if params.len() + 1 > MAX_PARAMETERS {
                    self.diagnostics.push(AnalyzerDiagnostic {
                        message: format!(
                            "Methods cannot have more than {MAX_PARAMETERS} parameters",
                        ),
                        span: method.signature.span,
                        severity: Severity::Error,
                        related: None,
                    });
                }
            }
            SignatureKind::Getter(_) | SignatureKind::Setter { .. } => {}
        }

        // Walk the method body, tracking locals
        self.push_scope();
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
        self.pop_scope();
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(defs) => {
                self.push_scope();
                for def in defs {
                    self.visit_definition(def);
                }
                self.pop_scope();
            }
            StmtKind::For { sequence, body, .. } => {
                self.visit_expr(sequence);
                self.push_scope();
                // The for-loop creates a hidden iterator + the loop variable
                self.local_count += 1; // loop variable
                self.visit_stmt(body);
                self.pop_scope();
            }
            _ => {
                wren_syntax::visitor::walk_stmt(self, stmt);
            }
        }
    }

    // Block arg param count limit
    fn visit_expr(&mut self, expr: &Expr) {
        if let ExprKind::BlockArg(block) = &expr.kind {
            if block.params.len() > MAX_PARAMETERS {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Block arguments cannot have more than {MAX_PARAMETERS} parameters",
                    ),
                    span: block.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}
