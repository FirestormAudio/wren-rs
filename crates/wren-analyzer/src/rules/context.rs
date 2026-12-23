//! Pass 2: Context checks (this/super/break/continue/field/return/static constructor).

use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::AnalyzerDiagnostic;

pub(crate) struct ContextChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
    in_class: bool,
    in_method: bool,
    in_static_method: bool,
    in_constructor: bool,
    loop_depth: usize,
}

impl ContextChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
            in_class: false,
            in_method: false,
            in_static_method: false,
            in_constructor: false,
            loop_depth: 0,
        }
    }

    /// Separate from the visitor methods to keep their stack frames small, since
    /// they recurse deeply.
    fn report(&mut self, severity: Severity, message: &str, span: Span) {
        self.diagnostics.push(AnalyzerDiagnostic {
            message: message.to_string(),
            span,
            severity,
            related: None,
        });
    }
}

impl SyntaxVisitor for ContextChecker {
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
        // A constructor cannot be static
        if method.is_constructor && method.is_static {
            self.diagnostics.push(AnalyzerDiagnostic {
                message: "A constructor cannot be static".to_string(),
                span: method.signature.span,
                severity: Severity::Error,
                related: None,
            });
        }

        let saved_method = self.in_method;
        let saved_static = self.in_static_method;
        let saved_ctor = self.in_constructor;

        self.in_method = true;
        self.in_static_method = method.is_static;
        self.in_constructor = method.is_constructor;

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

        self.in_method = saved_method;
        self.in_static_method = saved_static;
        self.in_constructor = saved_ctor;
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Break if self.loop_depth == 0 => {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "'break' cannot be used outside of a loop".to_string(),
                    span: stmt.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
            StmtKind::Continue if self.loop_depth == 0 => {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "'continue' cannot be used outside of a loop".to_string(),
                    span: stmt.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
            StmtKind::Return(Some(_value)) if self.in_constructor => {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "A constructor cannot return a value".to_string(),
                    span: stmt.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
            StmtKind::While { condition, body } => {
                self.visit_expr(condition);
                self.loop_depth += 1;
                self.visit_stmt(body);
                self.loop_depth -= 1;
                return;
            }
            StmtKind::For { sequence, body, .. } => {
                self.visit_expr(sequence);
                self.loop_depth += 1;
                self.visit_stmt(body);
                self.loop_depth -= 1;
                return;
            }
            _ => {}
        }
        wren_syntax::visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::This => {
                if !self.in_method {
                    self.report(
                        Severity::Error,
                        "'this' cannot be used outside of a method",
                        expr.span,
                    );
                } else if self.in_static_method {
                    self.report(
                        Severity::Error,
                        "'this' cannot be used in a static method",
                        expr.span,
                    );
                }
            }
            ExprKind::Super(super_expr) => {
                if !self.in_method {
                    self.report(
                        Severity::Error,
                        "'super' cannot be used outside of a method",
                        expr.span,
                    );
                } else if self.in_static_method {
                    self.report(
                        Severity::Warning,
                        "'super' in a static method refers to 'Class', not to the \
                                  superclass",
                        expr.span,
                    );
                }
                if self.in_constructor
                    && super_expr.method.is_none()
                    && super_expr.args.is_none()
                    && super_expr.block_arg.is_none()
                {
                    self.report(
                        Severity::Error,
                        "A superclass constructor must have an argument list",
                        expr.span,
                    );
                }
            }
            ExprKind::Field(_) => {
                if !self.in_method {
                    self.report(
                        Severity::Error,
                        "Instance fields can only be used inside a method",
                        expr.span,
                    );
                } else if self.in_static_method {
                    self.report(
                        Severity::Error,
                        "Instance fields cannot be used in a static method",
                        expr.span,
                    );
                }
            }
            ExprKind::StaticField(_) if !self.in_class => {
                self.report(
                    Severity::Error,
                    "Static fields can only be used inside a class",
                    expr.span,
                );
            }
            _ => {}
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}
