//! Inlay hints provider — shows parameter names at call sites.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};
use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

use crate::builtins;
use crate::symbols::span_to_range;

/// Generate inlay hints for a file.
pub fn inlay_hints(
    index: &SymbolIndex,
    module: &Module,
    source: &str,
    range: Range,
) -> Vec<InlayHint> {
    let mut collector = HintCollector {
        index,
        source,
        range,
        hints: Vec::new(),
    };
    collector.visit_module(module);
    collector.hints
}

struct HintCollector<'a, 'src> {
    index: &'a SymbolIndex,
    source: &'src str,
    range: Range,
    hints: Vec<InlayHint>,
}

impl HintCollector<'_, '_> {
    /// Check if a span falls within the requested range.
    fn in_range(&self, span: Span) -> bool {
        let r = span_to_range(span, self.source);
        // Overlap check
        !(r.end.line < self.range.start.line
            || (r.end.line == self.range.start.line
                && r.end.character < self.range.start.character)
            || r.start.line > self.range.end.line
            || (r.start.line == self.range.end.line
                && r.start.character > self.range.end.character))
    }

    /// Try to find parameter names for a method call, and emit hints.
    /// `receiver_class` is `Some("System")` for `System.print(x)`, etc.
    fn emit_param_hints(&mut self, receiver_class: Option<&str>, method_name: &str, args: &[Expr]) {
        if args.is_empty() {
            return;
        }

        // Search for matching method definitions in the file index
        let defs: Vec<_> = self
            .index
            .definitions
            .iter()
            .filter(|d| {
                d.name == method_name
                    && matches!(
                        d.kind,
                        SymKind::Method
                            | SymKind::StaticMethod
                            | SymKind::Constructor
                            | SymKind::Setter
                    )
                    && d.params.len() == args.len()
            })
            .collect();

        // If we found a definition in the file, use its param names.
        // Otherwise, try built-in signatures.
        let builtin_params;
        let param_names: Vec<&str> = if let Some(def) = defs.first() {
            def.params.iter().map(String::as_str).collect()
        } else if let Some(cls) = receiver_class {
            if let Some(params) = builtins::lookup(cls, method_name, args.len()) {
                builtin_params = params;
                builtin_params.to_vec()
            } else {
                return;
            }
        } else {
            return;
        };

        for (param_name, arg) in param_names.iter().zip(args.iter()) {
            // Don't show hint if the argument is already the same name as the parameter
            if let ExprKind::Variable(name) = &arg.kind {
                if name == *param_name {
                    continue;
                }
            }
            // Don't show hint for single-character parameter names
            if param_name.len() <= 1 {
                continue;
            }

            let position = span_to_range(arg.span, self.source).start;
            self.hints.push(InlayHint {
                position,
                label: InlayHintLabel::String(format!("{param_name}: ")),
                kind: Some(InlayHintKind::PARAMETER),
                text_edits: None,
                tooltip: None,
                padding_left: None,
                padding_right: None,
                data: None,
            });
        }
    }
}

impl SyntaxVisitor for HintCollector<'_, '_> {
    fn visit_expr(&mut self, expr: &Expr) {
        if !self.in_range(expr.span) {
            return; // Skip expressions outside the requested range
        }

        match &expr.kind {
            ExprKind::DotCall {
                receiver,
                method,
                args: Some(args),
                block_arg,
                ..
            } => {
                // Extract receiver class name for built-in lookup
                let receiver_class = if let ExprKind::Variable(name) = &receiver.kind {
                    if name.chars().next().is_some_and(char::is_uppercase) {
                        Some(name.as_str())
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.visit_expr(receiver);
                self.emit_param_hints(receiver_class, method, args);
                for a in args {
                    self.visit_expr(a);
                }
                if let Some(b) = block_arg {
                    self.visit_expr(b);
                }
                return;
            }
            ExprKind::ImplicitThisCall {
                method,
                args: Some(args),
                block_arg,
                ..
            } => {
                self.emit_param_hints(None, method, args);
                for a in args {
                    self.visit_expr(a);
                }
                if let Some(b) = block_arg {
                    self.visit_expr(b);
                }
                return;
            }
            ExprKind::Super(SuperExpr::Named {
                method,
                args: Some(args),
                ..
            }) => {
                self.emit_param_hints(None, method, args);
                for a in args {
                    self.visit_expr(a);
                }
                return;
            }
            _ => {}
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}
