//! Folding range provider — code folding for classes, methods, blocks, etc.

use tower_lsp::lsp_types::*;
use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

/// Extract folding ranges from a parsed module.
pub fn folding_ranges(module: &Module, source: &str) -> Vec<FoldingRange> {
    let mut collector = FoldCollector {
        source,
        ranges: Vec::new(),
    };
    collector.visit_module(module);

    // Also fold multi-line comments (scan source directly)
    fold_comments(source, &mut collector.ranges);

    // Also fold consecutive import lines
    fold_imports(module, source, &mut collector.ranges);

    collector.ranges
}

struct FoldCollector<'src> {
    source: &'src str,
    ranges: Vec<FoldingRange>,
}

impl FoldCollector<'_> {
    fn add_span(&mut self, span: Span, kind: Option<FoldingRangeKind>) {
        let (start_line, _) = span_to_line_col(self.source, span.start);
        let (end_line, _) = span_to_line_col(self.source, span.end);
        // Only fold if it spans multiple lines
        if end_line > start_line {
            self.ranges.push(FoldingRange {
                start_line,
                start_character: None,
                end_line,
                end_character: None,
                kind,
                collapsed_text: None,
            });
        }
    }
}

impl SyntaxVisitor for FoldCollector<'_> {
    fn visit_class(&mut self, class: &ClassDecl) {
        self.add_span(class.span, None);
        // Walk children
        for method in &class.methods {
            self.visit_method(method);
        }
    }

    fn visit_method(&mut self, method: &MethodDef) {
        self.add_span(method.span, None);
        // Walk body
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
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Block(_) => {
                self.add_span(stmt.span, None);
            }
            StmtKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.add_span(stmt.span, None);
                self.visit_stmt(then_branch);
                if let Some(e) = else_branch {
                    self.visit_stmt(e);
                }
                return;
            }
            StmtKind::While { body, .. } | StmtKind::For { body, .. } => {
                self.add_span(stmt.span, None);
                self.visit_stmt(body);
                return;
            }
            _ => {}
        }
        wren_syntax::visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::BlockArg(block) => {
                self.add_span(block.span, None);
            }
            ExprKind::List(items) if items.len() > 3 => {
                self.add_span(expr.span, None);
            }
            ExprKind::Map(entries) if entries.len() > 3 => {
                self.add_span(expr.span, None);
            }
            _ => {}
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}

/// Fold multi-line block comments (`/* ... */`) and consecutive line comments.
fn fold_comments(source: &str, ranges: &mut Vec<FoldingRange>) {
    let bytes = source.as_bytes();
    let mut i = 0;
    let mut line_comment_start: Option<u32> = None;
    let mut line_comment_end: u32 = 0;
    let mut current_line: u32 = 0;

    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            // Block comment — find matching close
            let start_line = current_line;
            let mut depth = 1;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\n' {
                    current_line += 1;
                } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 1;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 1;
                }
                i += 1;
            }
            if current_line > start_line {
                ranges.push(FoldingRange {
                    start_line,
                    start_character: None,
                    end_line: current_line,
                    end_character: None,
                    kind: Some(FoldingRangeKind::Comment),
                    collapsed_text: None,
                });
            }
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            // Line comment
            if line_comment_start.is_none() {
                line_comment_start = Some(current_line);
            }
            line_comment_end = current_line;
            // Skip to end of line
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        }

        if i < bytes.len() && bytes[i] == b'\n' {
            current_line += 1;
            // Check if the next line is NOT a comment — flush consecutive comments
            let next_is_comment = {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                j + 1 < bytes.len() && bytes[j] == b'/' && bytes[j + 1] == b'/'
            };
            if !next_is_comment {
                if let Some(start) = line_comment_start {
                    if line_comment_end > start {
                        ranges.push(FoldingRange {
                            start_line: start,
                            start_character: None,
                            end_line: line_comment_end,
                            end_character: None,
                            kind: Some(FoldingRangeKind::Comment),
                            collapsed_text: None,
                        });
                    }
                    line_comment_start = None;
                }
            }
        }
        i += 1;
    }

    // Flush trailing consecutive line comments
    if let Some(start) = line_comment_start {
        if line_comment_end > start {
            ranges.push(FoldingRange {
                start_line: start,
                start_character: None,
                end_line: line_comment_end,
                end_character: None,
                kind: Some(FoldingRangeKind::Comment),
                collapsed_text: None,
            });
        }
    }
}

/// Fold consecutive import statements into a single region.
fn fold_imports(module: &Module, source: &str, ranges: &mut Vec<FoldingRange>) {
    let mut import_start: Option<u32> = None;
    let mut import_end: u32 = 0;

    for def in &module.definitions {
        if matches!(def.kind, DefinitionKind::Import(_)) {
            let (start, _) = span_to_line_col(source, def.span.start);
            let (end, _) = span_to_line_col(source, def.span.end);
            if import_start.is_none() {
                import_start = Some(start);
            }
            import_end = end;
        } else if import_start.is_some() {
            break; // Imports are typically at the top; stop at first non-import
        }
    }

    if let Some(start) = import_start {
        if import_end > start {
            ranges.push(FoldingRange {
                start_line: start,
                start_character: None,
                end_line: import_end,
                end_character: None,
                kind: Some(FoldingRangeKind::Imports),
                collapsed_text: None,
            });
        }
    }
}

/// Convert a byte offset to 0-based line and column.
fn span_to_line_col(source: &str, offset: usize) -> (u32, u32) {
    let offset = offset.min(source.len());
    let mut line = 0u32;
    let mut col = 0u32;
    for (i, ch) in source.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}
