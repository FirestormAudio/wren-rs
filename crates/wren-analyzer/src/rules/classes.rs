//! Pass 3: Class-level checks (duplicate methods, field count, foreign fields, self-inheritance).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::{AnalyzerDiagnostic, RelatedInfo};

use super::MAX_FIELDS;

pub(crate) struct ClassChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
}

impl ClassChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }
}

impl SyntaxVisitor for ClassChecker {
    fn visit_class(&mut self, class: &ClassDecl) {
        // --- Self-inheritance check ---
        if let Some(superclass) = &class.superclass {
            if let ExprKind::Variable(sc_name) = &superclass.kind {
                if sc_name == &class.name {
                    self.diagnostics.push(AnalyzerDiagnostic {
                        message: format!("Class '{}' cannot inherit from itself", class.name),
                        span: superclass.span,
                        severity: Severity::Error,
                        related: Some(RelatedInfo {
                            message: "Class defined here".to_string(),
                            span: class.name_span,
                        }),
                    });
                }
            }
        }

        // --- Duplicate method check ---
        let mut seen_methods: BTreeMap<String, Span> = BTreeMap::new();
        let mut seen_static_methods: BTreeMap<String, Span> = BTreeMap::new();

        for method in &class.methods {
            let name = method_signature_key(&method.signature.kind);
            let map = if method.is_static {
                &mut seen_static_methods
            } else {
                &mut seen_methods
            };

            if let Some(&prev_span) = map.get(&name) {
                let qualifier = if method.is_static { "static " } else { "" };
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Class '{}' already defines a {qualifier}method '{name}'",
                        class.name,
                    ),
                    span: method.signature.span,
                    severity: Severity::Error,
                    related: Some(RelatedInfo {
                        message: "Previously defined here".to_string(),
                        span: prev_span,
                    }),
                });
            } else {
                map.insert(name, method.signature.span);
            }
        }

        // --- Foreign class field usage check ---
        if class.is_foreign {
            let mut field_checker = ForeignFieldChecker {
                diagnostics: &mut self.diagnostics,
            };
            for method in &class.methods {
                if let Some(body) = &method.body {
                    match body {
                        MethodBody::Block(defs) => {
                            for def in defs {
                                field_checker.visit_definition(def);
                            }
                        }
                        MethodBody::Expression(expr) => {
                            field_checker.visit_expr(expr);
                        }
                    }
                }
            }
        }

        // --- Too many fields check ---
        if !class.is_foreign {
            let mut field_counter = FieldCounter::new();
            for method in &class.methods {
                if !method.is_static {
                    if let Some(body) = &method.body {
                        match body {
                            MethodBody::Block(defs) => {
                                for def in defs {
                                    field_counter.visit_definition(def);
                                }
                            }
                            MethodBody::Expression(expr) => {
                                field_counter.visit_expr(expr);
                            }
                        }
                    }
                }
            }
            if field_counter.fields.len() > MAX_FIELDS {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Class '{}' has {} instance fields, but the maximum is {}",
                        class.name,
                        field_counter.fields.len(),
                        MAX_FIELDS,
                    ),
                    span: class.name_span,
                    severity: Severity::Error,
                    related: None,
                });
            }
        }
    }
}

/// Produces a unique key from a method signature for duplicate detection.
fn method_signature_key(kind: &SignatureKind) -> String {
    match kind {
        SignatureKind::Getter(name) => name.clone(),
        SignatureKind::Method { name, params } => {
            format!("{}({})", name, params.len())
        }
        SignatureKind::Setter { name, .. } => format!("{name}=(_)"),
        SignatureKind::Subscript { params } => {
            format!("[{}]", params.len())
        }
        SignatureKind::SubscriptSetter { params, .. } => {
            format!("[{}]=(_)", params.len())
        }
        SignatureKind::Initializer { name, params } => {
            format!("construct {}({})", name, params.len())
        }
    }
}

/// Helper visitor that flags instance field usage inside foreign class bodies.
struct ForeignFieldChecker<'a> {
    diagnostics: &'a mut Vec<AnalyzerDiagnostic>,
}

impl SyntaxVisitor for ForeignFieldChecker<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Field(_) => {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "Cannot define fields in a foreign class".to_string(),
                    span: expr.span,
                    severity: Severity::Error,
                    related: None,
                });
            }
            ExprKind::Assign {
                target: AssignTarget::Field(_),
                target_span,
                value,
            } => {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "Cannot define fields in a foreign class".to_string(),
                    span: *target_span,
                    severity: Severity::Error,
                    related: None,
                });
                self.visit_expr(value);
            }
            _ => {
                wren_syntax::visitor::walk_expr(self, expr);
            }
        }
    }
}

/// Counts unique instance fields within a class.
struct FieldCounter {
    fields: BTreeMap<String, Span>,
}

impl FieldCounter {
    fn new() -> Self {
        Self {
            fields: BTreeMap::new(),
        }
    }
}

impl SyntaxVisitor for FieldCounter {
    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Field(name) => {
                self.fields.entry(name.clone()).or_insert(expr.span);
            }
            ExprKind::Assign {
                target: AssignTarget::Field(name),
                target_span,
                value,
            } => {
                self.fields.entry(name.clone()).or_insert(*target_span);
                self.visit_expr(value);
            }
            _ => {
                wren_syntax::visitor::walk_expr(self, expr);
            }
        }
    }
}
