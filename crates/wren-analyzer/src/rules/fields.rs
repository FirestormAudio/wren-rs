//! Pass 7: Unused field detection.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::AnalyzerDiagnostic;

/// Tracks which instance fields are written and read within a class,
/// and warns about fields that are written but never read or read but
/// never written.
pub(crate) struct UnusedFieldChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
}

impl UnusedFieldChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }
}

impl SyntaxVisitor for UnusedFieldChecker {
    fn visit_class(&mut self, class: &ClassDecl) {
        if class.is_foreign {
            return;
        }

        let mut written: BTreeMap<String, Span> = BTreeMap::new();
        let mut read: BTreeMap<String, Span> = BTreeMap::new();

        let mut collector = FieldUsageCollector {
            written: &mut written,
            read: &mut read,
        };

        for method in &class.methods {
            if !method.is_static {
                if let Some(body) = &method.body {
                    match body {
                        MethodBody::Block(defs) => {
                            for def in defs {
                                collector.visit_definition(def);
                            }
                        }
                        MethodBody::Expression(expr) => {
                            collector.visit_expr(expr);
                        }
                    }
                }
            }
        }

        // Warn about fields written but never read
        for (name, span) in &written {
            if !name.starts_with('_') || name.len() <= 1 {
                continue;
            }
            if !read.contains_key(name) {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Field '{}' is written but never read in class '{}'",
                        name, class.name
                    ),
                    span: *span,
                    severity: Severity::Warning,
                    related: None,
                });
            }
        }

        // Warn about fields read but never written
        for (name, span) in &read {
            if !name.starts_with('_') || name.len() <= 1 {
                continue;
            }
            if !written.contains_key(name) {
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: format!(
                        "Field '{}' is read but never written in class '{}'",
                        name, class.name
                    ),
                    span: *span,
                    severity: Severity::Warning,
                    related: None,
                });
            }
        }
    }
}

/// Collects field read/write usage within class method bodies.
struct FieldUsageCollector<'a> {
    written: &'a mut BTreeMap<String, Span>,
    read: &'a mut BTreeMap<String, Span>,
}

impl SyntaxVisitor for FieldUsageCollector<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Field(name) => {
                // Bare field reference is a read
                self.read.entry(name.clone()).or_insert(expr.span);
            }
            ExprKind::Assign {
                target: AssignTarget::Field(name),
                target_span,
                value,
            } => {
                // Field assignment is a write
                self.written.entry(name.clone()).or_insert(*target_span);
                self.visit_expr(value);
            }
            _ => {
                wren_syntax::visitor::walk_expr(self, expr);
            }
        }
    }
}
