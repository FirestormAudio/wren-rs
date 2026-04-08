//! Selection range — smart expand/shrink selection.
//!
//! Walks the AST to find all nested spans containing the cursor position,
//! then builds a chain from innermost (identifier) to outermost (module).

use tower_lsp::lsp_types::*;
use wren_syntax::ast::*;
use wren_syntax::span::Span;

use crate::symbols::{offset_to_position, span_to_range};

/// Build a selection range chain for the given cursor offset.
pub fn selection_ranges(module: &Module, source: &str, offsets: &[usize]) -> Vec<SelectionRange> {
    offsets
        .iter()
        .map(|&offset| {
            let mut spans = Vec::new();
            collect_spans_module(module, offset, &mut spans);
            // Add whole-document span
            spans.push(module.span);
            // Deduplicate and sort from outermost to innermost
            spans.sort_by(|a, b| {
                let len_a = a.end - a.start;
                let len_b = b.end - b.start;
                len_b.cmp(&len_a) // largest first
            });
            spans.dedup();
            build_chain(&spans, source)
        })
        .collect()
}

fn build_chain(spans: &[Span], source: &str) -> SelectionRange {
    // spans are sorted outermost-first; build from outermost inward
    let mut result: Option<SelectionRange> = None;
    for span in spans {
        let range = span_to_range(*span, source);
        result = Some(SelectionRange {
            range,
            parent: result.map(Box::new),
        });
    }
    result.unwrap_or_else(|| SelectionRange {
        range: Range::new(
            offset_to_position(0, source),
            offset_to_position(source.len(), source),
        ),
        parent: None,
    })
}

fn contains(span: Span, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}

fn collect_spans_module(module: &Module, offset: usize, spans: &mut Vec<Span>) {
    for def in &module.definitions {
        if contains(def.span, offset) {
            collect_spans_definition(def, offset, spans);
        }
    }
}

fn collect_spans_definition(def: &Definition, offset: usize, spans: &mut Vec<Span>) {
    if contains(def.span, offset) {
        spans.push(def.span);
    }
    match &def.kind {
        DefinitionKind::Class(class) => collect_spans_class(class, offset, spans),
        DefinitionKind::Variable(var) => collect_spans_var(var, offset, spans),
        DefinitionKind::Import(import) => collect_spans_import(import, offset, spans),
        DefinitionKind::Statement(stmt) => collect_spans_stmt(stmt, offset, spans),
    }
}

fn collect_spans_class(class: &ClassDecl, offset: usize, spans: &mut Vec<Span>) {
    if contains(class.span, offset) {
        spans.push(class.span);
    }
    if contains(class.name_span, offset) {
        spans.push(class.name_span);
    }
    if let Some(sc) = &class.superclass {
        collect_spans_expr(sc, offset, spans);
    }
    for method in &class.methods {
        if contains(method.span, offset) {
            collect_spans_method(method, offset, spans);
        }
    }
}

fn collect_spans_method(method: &MethodDef, offset: usize, spans: &mut Vec<Span>) {
    spans.push(method.span);
    if contains(method.signature.span, offset) {
        spans.push(method.signature.span);
        collect_spans_signature(&method.signature.kind, offset, spans);
    }
    if let Some(body) = &method.body {
        match body {
            MethodBody::Block(defs) => {
                for def in defs {
                    if contains(def.span, offset) {
                        collect_spans_definition(def, offset, spans);
                    }
                }
            }
            MethodBody::Expression(expr) => collect_spans_expr(expr, offset, spans),
        }
    }
}

fn collect_spans_signature(kind: &SignatureKind, offset: usize, spans: &mut Vec<Span>) {
    match kind {
        SignatureKind::Method { params, .. }
        | SignatureKind::Subscript { params }
        | SignatureKind::Initializer { params, .. } => {
            for p in params {
                if contains(p.span, offset) {
                    spans.push(p.span);
                }
            }
        }
        SignatureKind::Setter { param, .. } => {
            if contains(param.span, offset) {
                spans.push(param.span);
            }
        }
        SignatureKind::SubscriptSetter {
            params,
            value_param,
        } => {
            for p in params {
                if contains(p.span, offset) {
                    spans.push(p.span);
                }
            }
            if contains(value_param.span, offset) {
                spans.push(value_param.span);
            }
        }
        SignatureKind::Getter(_) => {}
    }
}

fn collect_spans_var(var: &VarDecl, offset: usize, spans: &mut Vec<Span>) {
    if contains(var.span, offset) {
        spans.push(var.span);
    }
    if contains(var.name_span, offset) {
        spans.push(var.name_span);
    }
    if let Some(init) = &var.initializer {
        collect_spans_expr(init, offset, spans);
    }
}

fn collect_spans_import(import: &ImportStmt, offset: usize, spans: &mut Vec<Span>) {
    if contains(import.span, offset) {
        spans.push(import.span);
    }
    if contains(import.module_span, offset) {
        spans.push(import.module_span);
    }
    for v in &import.variables {
        if contains(v.span, offset) {
            spans.push(v.span);
        }
        if contains(v.name_span, offset) {
            spans.push(v.name_span);
        }
        if let Some(alias_span) = v.alias_span {
            if contains(alias_span, offset) {
                spans.push(alias_span);
            }
        }
    }
}

fn collect_spans_stmt(stmt: &Stmt, offset: usize, spans: &mut Vec<Span>) {
    if contains(stmt.span, offset) {
        spans.push(stmt.span);
    }
    match &stmt.kind {
        StmtKind::Expression(expr) => collect_spans_expr(expr, offset, spans),
        StmtKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_spans_expr(condition, offset, spans);
            if contains(then_branch.span, offset) {
                collect_spans_stmt(then_branch, offset, spans);
            }
            if let Some(alt) = else_branch {
                if contains(alt.span, offset) {
                    collect_spans_stmt(alt, offset, spans);
                }
            }
        }
        StmtKind::While { condition, body } => {
            collect_spans_expr(condition, offset, spans);
            if contains(body.span, offset) {
                collect_spans_stmt(body, offset, spans);
            }
        }
        StmtKind::For {
            variable_span,
            sequence,
            body,
            ..
        } => {
            if contains(*variable_span, offset) {
                spans.push(*variable_span);
            }
            collect_spans_expr(sequence, offset, spans);
            if contains(body.span, offset) {
                collect_spans_stmt(body, offset, spans);
            }
        }
        StmtKind::Return(Some(expr)) => collect_spans_expr(expr, offset, spans),
        StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
        StmtKind::Block(defs) => {
            for def in defs {
                if contains(def.span, offset) {
                    collect_spans_definition(def, offset, spans);
                }
            }
        }
        StmtKind::VarDecl(var) => collect_spans_var(var, offset, spans),
    }
}

fn collect_spans_expr(expr: &Expr, offset: usize, spans: &mut Vec<Span>) {
    if !contains(expr.span, offset) {
        return;
    }
    spans.push(expr.span);

    match &expr.kind {
        ExprKind::Number(_)
        | ExprKind::String(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::This => {}

        ExprKind::Variable(_) | ExprKind::Field(_) | ExprKind::StaticField(_) => {}

        ExprKind::Interpolation(parts) => {
            for part in parts {
                if let InterpolationPart::Expr(e) = part {
                    collect_spans_expr(e, offset, spans);
                }
            }
        }

        ExprKind::Grouping(inner) => collect_spans_expr(inner, offset, spans),

        ExprKind::List(elements) => {
            for el in elements {
                collect_spans_expr(el, offset, spans);
            }
        }

        ExprKind::Map(entries) => {
            for entry in entries {
                collect_spans_expr(&entry.key, offset, spans);
                collect_spans_expr(&entry.value, offset, spans);
            }
        }

        ExprKind::Unary { operand, .. } => collect_spans_expr(operand, offset, spans),

        ExprKind::Binary { left, right, .. } => {
            collect_spans_expr(left, offset, spans);
            collect_spans_expr(right, offset, spans);
        }

        ExprKind::LogicalAnd { left, right } | ExprKind::LogicalOr { left, right } => {
            collect_spans_expr(left, offset, spans);
            collect_spans_expr(right, offset, spans);
        }

        ExprKind::Is {
            value, type_expr, ..
        } => {
            collect_spans_expr(value, offset, spans);
            collect_spans_expr(type_expr, offset, spans);
        }

        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_spans_expr(condition, offset, spans);
            collect_spans_expr(then_expr, offset, spans);
            collect_spans_expr(else_expr, offset, spans);
        }

        ExprKind::DotCall {
            receiver,
            method_span,
            args,
            block_arg,
            ..
        } => {
            collect_spans_expr(receiver, offset, spans);
            if contains(*method_span, offset) {
                spans.push(*method_span);
            }
            if let Some(args) = args {
                for arg in args {
                    collect_spans_expr(arg, offset, spans);
                }
            }
            if let Some(block) = block_arg {
                collect_spans_expr(block, offset, spans);
            }
        }

        ExprKind::Subscript { receiver, args } => {
            collect_spans_expr(receiver, offset, spans);
            for arg in args {
                collect_spans_expr(arg, offset, spans);
            }
        }

        ExprKind::SubscriptAssign {
            receiver,
            args,
            value,
        } => {
            collect_spans_expr(receiver, offset, spans);
            for arg in args {
                collect_spans_expr(arg, offset, spans);
            }
            collect_spans_expr(value, offset, spans);
        }

        ExprKind::Assign {
            target_span, value, ..
        } => {
            if contains(*target_span, offset) {
                spans.push(*target_span);
            }
            collect_spans_expr(value, offset, spans);
        }

        ExprKind::SetterCall {
            receiver,
            name_span,
            value,
            ..
        } => {
            collect_spans_expr(receiver, offset, spans);
            if contains(*name_span, offset) {
                spans.push(*name_span);
            }
            collect_spans_expr(value, offset, spans);
        }

        ExprKind::BlockArg(block) => {
            if contains(block.span, offset) {
                spans.push(block.span);
            }
            for p in &block.params {
                if contains(p.span, offset) {
                    spans.push(p.span);
                }
            }
            match &block.body {
                BlockBody::Expression(e) => collect_spans_expr(e, offset, spans),
                BlockBody::Statements(defs) => {
                    for def in defs {
                        if contains(def.span, offset) {
                            collect_spans_definition(def, offset, spans);
                        }
                    }
                }
            }
        }

        ExprKind::ImplicitThisCall {
            method_span,
            args,
            block_arg,
            ..
        } => {
            if contains(*method_span, offset) {
                spans.push(*method_span);
            }
            if let Some(args) = args {
                for arg in args {
                    collect_spans_expr(arg, offset, spans);
                }
            }
            if let Some(block) = block_arg {
                collect_spans_expr(block, offset, spans);
            }
        }

        ExprKind::ImplicitThisSetter {
            name_span, value, ..
        } => {
            if contains(*name_span, offset) {
                spans.push(*name_span);
            }
            collect_spans_expr(value, offset, spans);
        }

        ExprKind::Call { callee, args } => {
            collect_spans_expr(callee, offset, spans);
            for arg in args {
                collect_spans_expr(arg, offset, spans);
            }
        }

        ExprKind::Super(sup) => match sup {
            SuperExpr::Named {
                method_span, args, ..
            } => {
                if contains(*method_span, offset) {
                    spans.push(*method_span);
                }
                if let Some(args) = args {
                    for arg in args {
                        collect_spans_expr(arg, offset, spans);
                    }
                }
            }
            SuperExpr::Unnamed { args } => {
                for arg in args {
                    collect_spans_expr(arg, offset, spans);
                }
            }
            SuperExpr::Bare => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_selection_range_chain() {
        let src = "class Foo {\n  bar() {\n    var x = 1\n  }\n}";
        let parsed = wren_syntax::parser::parse(src);
        // Cursor on 'x' — should get identifier → var decl → stmt → method → class → module
        let offset = src.find("x =").unwrap(); // the 'x' in 'var x = 1'
        let ranges = selection_ranges(&parsed.module, src, &[offset]);
        assert_eq!(ranges.len(), 1);

        // Walk the chain and ensure it grows
        let mut r = &ranges[0];
        let mut sizes = vec![range_size(r.range, src)];
        while let Some(parent) = &r.parent {
            r = parent;
            sizes.push(range_size(r.range, src));
        }
        // Each parent should be >= the child
        for w in sizes.windows(2) {
            assert!(w[1] >= w[0], "parent should be >= child: {sizes:?}");
        }
        // We should have at least 3 levels (identifier, var decl, method/class/module)
        assert!(sizes.len() >= 3, "expected ≥3 levels, got {}", sizes.len());
    }

    fn range_size(range: Range, _source: &str) -> u32 {
        // Approximate: use line difference + character difference
        (range.end.line - range.start.line) * 1000
            + range.end.character.saturating_sub(range.start.character)
    }
}
