//! Pass 5: Flow analysis (unreachable code, constant conditions).

use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::*;
use wren_syntax::visitor::SyntaxVisitor;

use crate::AnalyzerDiagnostic;

pub(crate) struct FlowChecker {
    pub(crate) diagnostics: Vec<AnalyzerDiagnostic>,
}

impl FlowChecker {
    pub(crate) fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }

    /// Check a block of definitions for unreachable code.
    fn check_defs_reachability(&mut self, defs: &[Definition]) {
        let mut terminated = false;
        for (i, def) in defs.iter().enumerate() {
            if terminated {
                // The rest of the defs are unreachable
                // Only report once — on the first unreachable definition
                self.diagnostics.push(AnalyzerDiagnostic {
                    message: "Unreachable code".to_string(),
                    span: def.span,
                    severity: Severity::Warning,
                    related: None,
                });
                // Still visit remaining defs for other checks, but don't
                // emit more unreachable warnings for this block
                for def in &defs[i..] {
                    self.visit_definition(def);
                }
                return;
            }

            if is_terminal_def(def) {
                terminated = true;
            }

            self.visit_definition(def);
        }
    }
}

/// Returns true if a definition always terminates control flow (return/break/continue).
fn is_terminal_def(def: &Definition) -> bool {
    if let DefinitionKind::Statement(stmt) = &def.kind {
        is_terminal_stmt(stmt)
    } else {
        false
    }
}

/// Returns true if a statement always terminates control flow.
fn is_terminal_stmt(stmt: &Stmt) -> bool {
    match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => true,
        StmtKind::Block(defs) => defs.last().is_some_and(is_terminal_def),
        StmtKind::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => is_terminal_stmt(then_branch) && is_terminal_stmt(else_branch),
        _ => false,
    }
}

impl SyntaxVisitor for FlowChecker {
    fn visit_method(&mut self, method: &MethodDef) {
        if let Some(body) = &method.body {
            match body {
                MethodBody::Block(defs) => {
                    self.check_defs_reachability(defs); // already visited children
                }
                MethodBody::Expression(expr) => {
                    self.visit_expr(expr);
                }
            }
        }
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(defs) => {
                self.check_defs_reachability(defs);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                // Constant condition check
                match &condition.kind {
                    ExprKind::Bool(true) => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Condition is always true".to_string(),
                            span: condition.span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    ExprKind::Bool(false) => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Condition is always false".to_string(),
                            span: condition.span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    ExprKind::Null => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Condition is always null (falsy)".to_string(),
                            span: condition.span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    _ => {}
                }
                self.visit_expr(condition);
                self.visit_stmt(then_branch);
                if let Some(alt) = else_branch {
                    self.visit_stmt(alt);
                }
            }
            StmtKind::While { condition, body } => {
                match &condition.kind {
                    ExprKind::Bool(false) => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Condition is always false; loop body never executes"
                                .to_string(),
                            span: condition.span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    ExprKind::Null => {
                        self.diagnostics.push(AnalyzerDiagnostic {
                            message: "Condition is always null (falsy); loop body never executes"
                                .to_string(),
                            span: condition.span,
                            severity: Severity::Warning,
                            related: None,
                        });
                    }
                    // `while (true)` is a common intentional infinite loop pattern — don't warn
                    _ => {}
                }
                self.visit_expr(condition);
                self.visit_stmt(body);
            }
            _ => {
                wren_syntax::visitor::walk_stmt(self, stmt);
            }
        }
    }

    // Constant ternary condition
    fn visit_expr(&mut self, expr: &Expr) {
        if let ExprKind::Conditional { condition, .. } = &expr.kind {
            match &condition.kind {
                ExprKind::Bool(true) => {
                    self.diagnostics.push(AnalyzerDiagnostic {
                        message: "Condition is always true".to_string(),
                        span: condition.span,
                        severity: Severity::Warning,
                        related: None,
                    });
                }
                ExprKind::Bool(false) => {
                    self.diagnostics.push(AnalyzerDiagnostic {
                        message: "Condition is always false".to_string(),
                        span: condition.span,
                        severity: Severity::Warning,
                        related: None,
                    });
                }
                ExprKind::Null => {
                    self.diagnostics.push(AnalyzerDiagnostic {
                        message: "Condition is always null (falsy)".to_string(),
                        span: condition.span,
                        severity: Severity::Warning,
                        related: None,
                    });
                }
                _ => {}
            }
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}
