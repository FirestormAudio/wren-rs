//! Semantic tokens provider — rich syntax highlighting driven by the AST.
//!
//! Uses the symbol index to provide accurate token classification that
//! goes beyond what TextMate grammars can do (e.g. distinguishing local
//! variables from parameters, or knowing that `Foo` is a class name).

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};
use wren_syntax::ast::*;
use wren_syntax::span::Span;
use wren_syntax::visitor::SyntaxVisitor;

/// The semantic token types we support.
pub const TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::NAMESPACE, // 0 — imports
    SemanticTokenType::CLASS,     // 1
    SemanticTokenType::METHOD,    // 2
    SemanticTokenType::PROPERTY,  // 3 — getters/setters/fields
    SemanticTokenType::VARIABLE,  // 4
    SemanticTokenType::PARAMETER, // 5
    SemanticTokenType::KEYWORD,   // 6
    SemanticTokenType::STRING,    // 7
    SemanticTokenType::NUMBER,    // 8
    SemanticTokenType::COMMENT,   // 9
    SemanticTokenType::OPERATOR,  // 10
    SemanticTokenType::FUNCTION,  // 11 — constructors
    SemanticTokenType::DECORATOR, // 12 — attributes
];

/// The semantic token modifiers we support.
pub const TOKEN_MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,     // 0
    SemanticTokenModifier::DEFINITION,      // 1
    SemanticTokenModifier::READONLY,        // 2
    SemanticTokenModifier::STATIC,          // 3
    SemanticTokenModifier::DEFAULT_LIBRARY, // 4
];

/// Build the semantic token legend.
pub fn legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TOKEN_TYPES.to_vec(),
        token_modifiers: TOKEN_MODIFIERS.to_vec(),
    }
}

/// Generate semantic tokens for a file.
pub fn semantic_tokens(index: &SymbolIndex, module: &Module, source: &str) -> Vec<SemanticToken> {
    let mut collector = TokenCollector::new(source);

    // Emit tokens for definitions from the index
    for def in &index.definitions {
        let token_type = match def.kind {
            SymKind::Class => 1,
            SymKind::Method | SymKind::StaticMethod | SymKind::Setter | SymKind::Getter => 2,
            SymKind::Constructor => 11,
            SymKind::Field | SymKind::StaticField => 3,
            SymKind::ModuleVariable | SymKind::LocalVariable | SymKind::LoopVariable => 4,
            SymKind::Parameter => 5,
            SymKind::Import | SymKind::ImportedSymbol => 0,
        };
        let mut modifiers = 1u32; // DECLARATION
        if def.is_static {
            modifiers |= 1 << 3; // STATIC
        }
        collector.add(def.name_span, token_type, modifiers);
    }

    // Emit tokens for references from the index
    for r in &index.references {
        // Try to resolve the kind from definitions
        let token_type = if let Some(def) = index.definitions_of(r).first() {
            match def.kind {
                SymKind::Class => 1,
                SymKind::Method | SymKind::StaticMethod | SymKind::Setter => 2,
                SymKind::Constructor => 11,
                SymKind::Getter | SymKind::Field | SymKind::StaticField => 3,
                SymKind::ModuleVariable | SymKind::LocalVariable | SymKind::LoopVariable => 4,
                SymKind::Parameter => 5,
                SymKind::Import | SymKind::ImportedSymbol => 0,
            }
        } else {
            // Heuristic fallback for unresolved references (built-ins, cross-file).
            // Wren class names start uppercase; everything else is a method/variable.
            let name = &r.name;
            if is_builtin_class(name) || name.chars().next().is_some_and(char::is_uppercase) {
                1 // CLASS
            } else if r.ref_kind == wren_analyzer::index::RefKind::Read
                && is_likely_method_call(name)
            {
                2 // METHOD
            } else {
                4 // VARIABLE
            }
        };
        let modifiers = if is_builtin_class(&r.name) {
            1 << 4 // DEFAULT_LIBRARY
        } else {
            0
        };
        collector.add(r.span, token_type, modifiers);
    }

    // Walk the AST for literals, keywords, and operators
    let mut walker = LiteralWalker {
        collector: &mut collector,
    };
    walker.visit_module(module);

    collector.finish()
}

// ---------------------------------------------------------------------------

struct RawToken {
    line: u32,
    col: u32,
    length: u32,
    token_type: u32,
    modifiers: u32,
}

struct TokenCollector<'src> {
    source: &'src str,
    tokens: Vec<RawToken>,
}

impl<'src> TokenCollector<'src> {
    fn new(source: &'src str) -> Self {
        Self {
            source,
            tokens: Vec::new(),
        }
    }

    fn add(&mut self, span: Span, token_type: u32, modifiers: u32) {
        if span.is_empty() {
            return;
        }
        let (line, col) = Self::offset_to_line_col(self.source, span.start);
        let length = span.end.saturating_sub(span.start) as u32;
        self.tokens.push(RawToken {
            line,
            col,
            length,
            token_type,
            modifiers,
        });
    }

    fn finish(mut self) -> Vec<SemanticToken> {
        // Sort by position
        self.tokens.sort_by_key(|t| (t.line, t.col));

        // Deduplicate (keep first occurrence at each position)
        self.tokens.dedup_by_key(|t| (t.line, t.col));

        // Convert to delta-encoded format
        let mut prev_line = 0u32;
        let mut prev_col = 0u32;
        let mut result = Vec::with_capacity(self.tokens.len());

        for t in &self.tokens {
            let delta_line = t.line - prev_line;
            let delta_start = if delta_line == 0 {
                t.col - prev_col
            } else {
                t.col
            };
            result.push(SemanticToken {
                delta_line,
                delta_start,
                length: t.length,
                token_type: t.token_type,
                token_modifiers_bitset: t.modifiers,
            });
            prev_line = t.line;
            prev_col = t.col;
        }

        result
    }

    fn offset_to_line_col(source: &str, offset: usize) -> (u32, u32) {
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
                col += ch.len_utf16() as u32;
            }
        }
        (line, col)
    }
}

/// Walks the AST to emit tokens for literals (numbers, strings, booleans, null).
struct LiteralWalker<'a, 'src> {
    collector: &'a mut TokenCollector<'src>,
}

impl SyntaxVisitor for LiteralWalker<'_, '_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Number(_) => {
                self.collector.add(expr.span, 8, 0);
            }
            ExprKind::String(_) => {
                self.collector.add(expr.span, 7, 0);
            }
            ExprKind::Interpolation(_) => {
                // Don't emit a single STRING token over the whole interpolation —
                // the TextMate grammar handles string-part coloring, and the
                // recursive walk below will emit proper tokens for the embedded
                // expressions (variables, method calls, etc.).
            }
            ExprKind::Bool(_) | ExprKind::Null => {
                self.collector.add(expr.span, 6, 0);
            }
            ExprKind::This | ExprKind::Super(_) => {
                self.collector.add(expr.span, 6, 0);
            }
            _ => {}
        }
        wren_syntax::visitor::walk_expr(self, expr);
    }
}

// ---------------------------------------------------------------------------
// Helpers for unresolved-reference heuristics
// ---------------------------------------------------------------------------

/// Wren core-library class names.
const BUILTIN_CLASSES: &[&str] = &[
    "Bool", "Class", "Fiber", "Fn", "List", "Map", "Null", "Num", "Object", "Range", "Sequence",
    "String", "System",
];

/// Is `name` a known Wren built-in class?
fn is_builtin_class(name: &str) -> bool {
    BUILTIN_CLASSES.contains(&name)
}

/// Heuristic: names that look like method/function calls
/// (start lowercase, contain only ident chars).
fn is_likely_method_call(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_lowercase() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use wren_analyzer::index::SymbolIndex;
    use wren_syntax::parser;

    const TYPE_NAMES: &[&str] = &[
        "NAMESPACE",
        "CLASS",
        "METHOD",
        "PROPERTY",
        "VARIABLE",
        "PARAMETER",
        "KEYWORD",
        "STRING",
        "NUMBER",
        "COMMENT",
        "OPERATOR",
        "FUNCTION",
        "DECORATOR",
    ];

    fn token_dump(src: &str) -> Vec<(u32, u32, u32, u32, String)> {
        let parsed = parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);
        let tokens = semantic_tokens(&index, &parsed.module, src);
        let lines: Vec<&str> = src.lines().collect();
        let mut line = 0u32;
        let mut col = 0u32;
        let mut result = Vec::new();
        for t in &tokens {
            line += t.delta_line;
            col = if t.delta_line > 0 {
                t.delta_start
            } else {
                col + t.delta_start
            };
            let line_text = lines.get(line as usize).unwrap_or(&"");
            let text: String = line_text
                .chars()
                .skip(col as usize)
                .take(t.length as usize)
                .collect();
            result.push((line, col, t.token_type, t.token_modifiers_bitset, text));
        }
        result
    }

    fn find_token<'a>(
        tokens: &'a [(u32, u32, u32, u32, String)],
        text: &str,
    ) -> Vec<&'a (u32, u32, u32, u32, String)> {
        tokens.iter().filter(|t| t.4 == text).collect()
    }

    #[test]
    fn test_system_print_consistent() {
        // Top-level
        let tokens1 = token_dump(r#"System.print("hello")"#);
        let sys1 = find_token(&tokens1, "System");
        let print1 = find_token(&tokens1, "print");
        assert!(!sys1.is_empty(), "System should have a token at top-level");
        assert!(!print1.is_empty(), "print should have a token at top-level");

        // Inside class WITH its own print method
        let tokens2 = token_dump(
            r#"class Foo {
  construct new() {
    System.print("hello")
  }
  print(a, b) { System.print(a + b) }
}"#,
        );
        let sys2 = find_token(&tokens2, "System");
        let print2 = find_token(&tokens2, "print");

        // Dump for debugging
        for t in &tokens1 {
            eprintln!(
                "  top-level: L{}:C{} type={} mods={} {:?}",
                t.0, t.1, TYPE_NAMES[t.2 as usize], t.3, t.4
            );
        }
        for t in &tokens2 {
            eprintln!(
                "  in-class:  L{}:C{} type={} mods={} {:?}",
                t.0, t.1, TYPE_NAMES[t.2 as usize], t.3, t.4
            );
        }

        // System should always be CLASS (type=1)
        for s in &sys1 {
            assert_eq!(
                s.2, 1,
                "System should be CLASS at top-level, got {}",
                TYPE_NAMES[s.2 as usize]
            );
        }
        for s in &sys2 {
            assert_eq!(
                s.2, 1,
                "System should be CLASS in-class, got {}",
                TYPE_NAMES[s.2 as usize]
            );
        }

        // print (when used as System.print, i.e. dot-call) should always be METHOD (type=2)
        // Filter to only non-definition occurrences (the `print(a, b)` definition is separate)
        let print1_ref: Vec<_> = print1.iter().collect();
        for p in &print1_ref {
            assert_eq!(
                p.2, 2,
                "print should be METHOD at top-level, got {}",
                TYPE_NAMES[p.2 as usize]
            );
        }

        // In the class, there are print references from System.print AND a print definition
        // All should be METHOD (type=2)
        for p in &print2 {
            assert_eq!(
                p.2, 2,
                "print should be METHOD in-class, got {}",
                TYPE_NAMES[p.2 as usize]
            );
        }
    }
}
