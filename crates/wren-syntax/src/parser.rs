//! Parser for Wren source code.
//!
//! Converts a stream of tokens into an AST. The parser produces a partial AST
//! even in the presence of errors, making it suitable for IDE use.
//!
//! This is a Pratt parser (operator-precedence) that mirrors the structure of
//! the original `wren-core` compiler, but produces AST nodes instead of bytecode.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ast::*;
use crate::lexer::{Lexer, Token, TokenType};
use crate::span::Span;

/// Result of parsing Wren source code.
#[derive(Debug, Clone)]
pub struct ParseResult {
    /// The parsed module AST (may be partial if errors occurred).
    pub module: Module,
    /// Diagnostics (errors, warnings) encountered during parsing.
    pub diagnostics: Vec<Diagnostic>,
}

/// How complicated the source code may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How deep code may nest. Anything deeper is an error.
    ///
    /// Parsing and compiling are recursive, and this keeps them from overflowing the
    /// stack. A pair of parentheses counts as 7, a closure as 12 to 25 and a class
    /// with a method as 22, according to the stack that they take.
    ///
    /// Parsing and compiling take up to 40 KB of stack, plus 100 KB for each 1000 on
    /// 64-bit targets, or 75 KB on 32-bit ARM. It is half as much again if panics
    /// unwind, and six times as much without optimization.
    pub nesting: usize,
    /// Whether each operator, call and `else if` in a row counts as nesting too.
    ///
    /// They nest in the tree, and most code that uses the tree is recursive. See
    /// [`Expr::left_operand`] for how to avoid that.
    pub count_chains: bool,
}

impl Default for Limits {
    /// Compiling with these limits fits on a stack of 256 KB, if panics abort.
    fn default() -> Self {
        Self {
            nesting: 2000,
            count_chains: true,
        }
    }
}

/// Parse Wren source code into an AST.
///
/// Returns a [`ParseResult`] containing the module AST and any diagnostics.
/// The AST is always returned, even if there are errors (for IDE use).
pub fn parse(source: &str) -> ParseResult {
    parse_with_limits(source, Limits::default())
}

/// Like [`parse`], with other limits.
pub fn parse_with_limits(source: &str, limits: Limits) -> ParseResult {
    let mut parser = Parser::new(source, limits);
    let module = parser.parse_module();
    ParseResult {
        module,
        diagnostics: parser.diagnostics,
    }
}

/// Parse a single expression, with nothing after it.
pub fn parse_expression(source: &str) -> Result<Expr, Vec<Diagnostic>> {
    parse_expression_with_limits(source, Limits::default())
}

/// Like [`parse_expression`], with other limits.
pub fn parse_expression_with_limits(source: &str, limits: Limits) -> Result<Expr, Vec<Diagnostic>> {
    let mut parser = Parser::new(source, limits);
    parser.ignore_newlines();
    let expr = parser.expression();
    // The parser stops at the first token that can't continue the expression.
    if !parser.check(TokenType::Eof) {
        parser.error_at_current("Expected end of expression");
    }
    if parser.diagnostics.is_empty() {
        Ok(expr)
    } else {
        Err(parser.diagnostics)
    }
}

// ---- Precedence ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum Precedence {
    None,
    Lowest,
    Assignment,
    Conditional,
    LogicalOr,
    LogicalAnd,
    Equality,
    Is,
    Comparison,
    BitwiseOr,
    BitwiseXor,
    BitwiseAnd,
    BitwiseShift,
    Range,
    Term,
    Factor,
    Unary,
    Call,
    Primary,
}

impl Precedence {
    fn next(self) -> Precedence {
        match self {
            Precedence::None => Precedence::Lowest,
            Precedence::Lowest => Precedence::Assignment,
            Precedence::Assignment => Precedence::Conditional,
            Precedence::Conditional => Precedence::LogicalOr,
            Precedence::LogicalOr => Precedence::LogicalAnd,
            Precedence::LogicalAnd => Precedence::Equality,
            Precedence::Equality => Precedence::Is,
            Precedence::Is => Precedence::Comparison,
            Precedence::Comparison => Precedence::BitwiseOr,
            Precedence::BitwiseOr => Precedence::BitwiseXor,
            Precedence::BitwiseXor => Precedence::BitwiseAnd,
            Precedence::BitwiseAnd => Precedence::BitwiseShift,
            Precedence::BitwiseShift => Precedence::Range,
            Precedence::Range => Precedence::Term,
            Precedence::Term => Precedence::Factor,
            Precedence::Factor => Precedence::Unary,
            Precedence::Unary => Precedence::Call,
            Precedence::Call => Precedence::Primary,
            Precedence::Primary => Precedence::Primary,
        }
    }
}

fn get_precedence(token_type: TokenType) -> Precedence {
    match token_type {
        TokenType::Dot | TokenType::LeftParen | TokenType::LeftBracket => Precedence::Call,
        TokenType::Plus | TokenType::Minus => Precedence::Term,
        TokenType::Star | TokenType::Slash | TokenType::Percent => Precedence::Factor,
        TokenType::EqEq | TokenType::BangEq => Precedence::Equality,
        TokenType::Is => Precedence::Is,
        TokenType::Lt | TokenType::LtEq | TokenType::Gt | TokenType::GtEq => Precedence::Comparison,
        TokenType::Pipe => Precedence::BitwiseOr,
        TokenType::Caret => Precedence::BitwiseXor,
        TokenType::Amp => Precedence::BitwiseAnd,
        TokenType::LtLt | TokenType::GtGt => Precedence::BitwiseShift,
        TokenType::DotDot | TokenType::DotDotDot => Precedence::Range,
        TokenType::AmpAmp => Precedence::LogicalAnd,
        TokenType::PipePipe => Precedence::LogicalOr,
        TokenType::Question => Precedence::Assignment,
        _ => Precedence::None,
    }
}

// ---- Parser ----

struct Parser<'src> {
    lexer: Lexer<'src>,
    current: Token,
    previous: Token,
    diagnostics: Vec<Diagnostic>,
    had_error: bool,
    panic_mode: bool,
    /// Whether we're currently inside a class body (for implicit this calls).
    in_class: bool,
    /// Whether the next expression is the superclass of a class.
    is_superclass: bool,
    limits: Limits,
    /// Cost of the constructs around the current token. See [`Limits::nesting`].
    depth: usize,
    /// Highest `depth` reached so far within the current expression.
    deepest: usize,
    /// Set once the code turned out to be nested too deeply to parse.
    gave_up: bool,
}

// How much stack each construct takes, in the unit of [`Limits::nesting`].

// These two only take stack in recursive users of the tree.
const CHAIN_COST: usize = 2;
const ELSE_IF_COST: usize = 4;
const EXPRESSION_COST: usize = 7;
/// Being an operand of an infix operator, on top of [`EXPRESSION_COST`].
const OPERAND_COST: usize = 1;
const ARGUMENT_COST: usize = 2;
const MAP_ENTRY_COST: usize = 2;
const BLOCK_ARGUMENT_COST: usize = 4;
const STATEMENT_COST: usize = 8;
/// Being in a list of definitions and statements.
const DEFINITION_COST: usize = 5;
const CLASS_COST: usize = 17;

impl<'src> Parser<'src> {
    fn new(source: &'src str, limits: Limits) -> Self {
        let mut lexer = Lexer::new(source);
        let first = lexer.scan_token();
        let dummy = Token::new(TokenType::Eof, String::new(), 0, Span::point(0));
        Self {
            lexer,
            current: first,
            previous: dummy,
            diagnostics: Vec::new(),
            had_error: false,
            panic_mode: false,
            in_class: false,
            is_superclass: false,
            limits,
            depth: 0,
            deepest: 0,
            gave_up: false,
        }
    }

    // ---- Token management ----

    fn advance(&mut self) {
        loop {
            self.previous = core::mem::replace(&mut self.current, self.lexer.scan_token());
            if self.previous.token_type != TokenType::Error {
                break;
            }
            let msg = self.previous.lexeme.clone();
            let span = self.previous.span;
            self.error_at_span(span, &msg);
        }
    }

    fn check(&self, tt: TokenType) -> bool {
        self.current.token_type == tt
    }

    fn match_token(&mut self, tt: TokenType) -> bool {
        if self.check(tt) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn consume(&mut self, tt: TokenType, message: &str) {
        self.advance();
        if self.previous.token_type != tt {
            self.error(message);
            if self.current.token_type == tt {
                self.advance();
            }
        }
    }

    fn consume_line(&mut self, message: &str) {
        self.advance();
        if self.previous.token_type != TokenType::Line {
            let span = self.previous.span;
            self.error_at_span_cascaded(span, message);
            if self.current.token_type == TokenType::Line {
                self.advance();
            }
        }
        self.ignore_newlines();
    }

    fn ignore_newlines(&mut self) {
        while self.match_token(TokenType::Line) {}
    }

    fn allow_line_before_dot(&mut self) {
        if self.current.token_type == TokenType::Line {
            let is_dot = self.lexer.next_is_dot();
            if is_dot {
                self.advance();
            }
        }
    }

    // ---- Nesting depth ----

    /// Enter a construct that adds `cost` levels, to be left with `self.depth -= cost`.
    /// Returns false if that is too deep, after which only EOF is left to parse.
    fn enter(&mut self, cost: usize) -> bool {
        self.depth += cost;
        self.deepest = self.deepest.max(self.depth);
        self.check_depth()
    }

    fn check_depth(&mut self) -> bool {
        if self.deepest <= self.limits.nesting {
            return true;
        }
        // Skip the rest of the source, so that every caller unwinds.
        let span = self.current.span;
        self.error_at_span(span, "Code is nested too deeply.");
        self.gave_up = true;
        self.lexer.skip_to_end();
        self.current = self.lexer.scan_token();
        false
    }

    // ---- Error handling ----

    fn error(&mut self, message: &str) {
        let span = self.previous.span;
        self.error_at_span(span, message);
    }

    fn error_at_current(&mut self, message: &str) {
        let span = self.current.span;
        self.error_at_span(span, message);
    }

    fn error_at_span(&mut self, span: Span, message: &str) {
        if self.panic_mode || self.gave_up {
            return;
        }
        self.panic_mode = true;
        self.had_error = true;
        self.diagnostics.push(Diagnostic::error(message, span));
    }

    /// Report an error without entering panic mode.
    /// Still respects existing panic mode to avoid cascading errors.
    fn error_at_span_cascaded(&mut self, span: Span, message: &str) {
        if self.panic_mode || self.gave_up {
            return;
        }
        self.had_error = true;
        self.diagnostics.push(Diagnostic::error(message, span));
    }

    fn synchronize(&mut self) {
        self.panic_mode = false;
        while !self.check(TokenType::Eof) {
            if self.previous.token_type == TokenType::Line {
                return;
            }
            match self.current.token_type {
                TokenType::Class
                | TokenType::Var
                | TokenType::For
                | TokenType::If
                | TokenType::While
                | TokenType::Return => return,
                _ => {}
            }
            self.advance();
        }
    }

    // ---- Module parsing ----

    fn parse_module(&mut self) -> Module {
        log::trace!("parser: parse_module start");
        let start = self.current.span.start;
        let mut definitions = Vec::new();

        // Skip leading newlines
        self.ignore_newlines();

        while !self.check(TokenType::Eof) {
            // Reset panic mode between top-level definitions so that each
            // definition is an independent error-recovery point.
            self.panic_mode = false;

            let def = self.definition();
            definitions.push(def);

            // If an error occurred during parsing, synchronize to find the next
            // statement boundary before continuing.
            if self.panic_mode {
                self.synchronize();
                // Skip the newline check since synchronize already moved past it
                continue;
            }

            // Expect newline after definition (unless EOF)
            if !self.check(TokenType::Eof) {
                self.consume_line("Expected newline after statement");
            }
        }

        let end = self.previous.span.end;
        Module {
            definitions,
            span: Span::new(start, end),
        }
    }

    // ---- Definitions ----

    fn definition(&mut self) -> Definition {
        // What is inside checks the depth.
        self.depth += DEFINITION_COST;
        let definition = self.definition_inner();
        self.depth -= DEFINITION_COST;
        definition
    }

    #[inline(never)]
    fn definition_inner(&mut self) -> Definition {
        log::trace!(
            "parser: definition at byte {} (token={:?})",
            self.current.span.start,
            self.current.token_type
        );
        let start = self.current.span.start;

        // Parse attributes
        let mut attributes = Vec::new();
        while self.check(TokenType::Hash) {
            if let Some(attr) = self.parse_attribute() {
                attributes.push(attr);
            } else {
                self.synchronize();
                return self.error_definition(start);
            }
            while self.match_token(TokenType::Line) {}
        }

        let is_foreign = self.match_token(TokenType::Foreign);
        if is_foreign {
            self.consume(TokenType::Class, "Expect 'class' after 'foreign'.");
        }
        if is_foreign || self.match_token(TokenType::Class) {
            let kind = DefinitionKind::Class(self.nested_class(is_foreign));
            let span = Span::new(start, self.previous.span.end);
            return Definition {
                attributes,
                kind,
                span,
            };
        }

        for attr in &attributes {
            self.error_at_span_cascaded(
                attr.span,
                "Attributes can only be specified before a class or a method",
            );
        }
        if self.match_token(TokenType::Import) {
            self.import_definition(start)
        } else if self.match_token(TokenType::Var) {
            self.var_definition(start)
        } else {
            self.statement_definition()
        }
    }

    #[inline(never)]
    fn import_definition(&mut self, start: usize) -> Definition {
        let kind = DefinitionKind::Import(self.import_statement());
        Definition {
            attributes: Vec::new(),
            kind,
            span: Span::new(start, self.previous.span.end),
        }
    }

    #[inline(never)]
    fn var_definition(&mut self, start: usize) -> Definition {
        let kind = DefinitionKind::Variable(self.var_declaration());
        Definition {
            attributes: Vec::new(),
            kind,
            span: Span::new(start, self.previous.span.end),
        }
    }

    #[inline(never)]
    fn statement_definition(&mut self) -> Definition {
        let stmt = self.statement();
        let span = stmt.span;
        Definition {
            attributes: Vec::new(),
            kind: DefinitionKind::Statement(stmt),
            span,
        }
    }

    #[cold]
    fn error_definition(&mut self, start: usize) -> Definition {
        let end = self.previous.span.end;
        Definition {
            attributes: Vec::new(),
            kind: DefinitionKind::Statement(Stmt {
                kind: StmtKind::Expression(Expr {
                    kind: ExprKind::Null,
                    span: Span::new(start, end),
                }),
                span: Span::new(start, end),
            }),
            span: Span::new(start, end),
        }
    }

    // ---- Statements ----

    fn statement(&mut self) -> Stmt {
        let start = self.current.span.start;
        let stmt = if self.enter(STATEMENT_COST) {
            self.statement_inner()
        } else {
            Stmt {
                kind: StmtKind::Block(Vec::new()),
                span: Span::point(start),
            }
        };
        self.depth -= STATEMENT_COST;
        stmt
    }

    fn statement_inner(&mut self) -> Stmt {
        log::trace!(
            "parser: statement at byte {} (token={:?})",
            self.current.span.start,
            self.current.token_type
        );
        let start = self.current.span.start;

        if self.match_token(TokenType::Break) {
            let end = self.previous.span.end;
            Stmt {
                kind: StmtKind::Break,
                span: Span::new(start, end),
            }
        } else if self.match_token(TokenType::Continue) {
            let end = self.previous.span.end;
            Stmt {
                kind: StmtKind::Continue,
                span: Span::new(start, end),
            }
        } else if self.match_token(TokenType::Return) {
            self.return_statement(start)
        } else if self.match_token(TokenType::If) {
            self.if_statement(start)
        } else if self.match_token(TokenType::While) {
            self.while_statement(start)
        } else if self.match_token(TokenType::For) {
            self.for_statement(start)
        } else if self.match_token(TokenType::LeftBrace) {
            self.block_statement(start)
        } else {
            // Expression statement
            let expr = self.expression();
            let end = expr.span.end;
            Stmt {
                kind: StmtKind::Expression(expr),
                span: Span::new(start, end),
            }
        }
    }

    #[inline(never)]
    fn return_statement(&mut self, start: usize) -> Stmt {
        // No value if immediately followed by a newline, EOF, or `}`.
        // The `}` case arises in inline block bodies: `{ return }`.
        let value = if self.check(TokenType::Line)
            || self.check(TokenType::Eof)
            || self.check(TokenType::RightBrace)
        {
            None
        } else {
            Some(self.expression())
        };
        let end = self.previous.span.end;
        Stmt {
            kind: StmtKind::Return(value),
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn if_statement(&mut self, mut start: usize) -> Stmt {
        let depth = self.depth;
        let mut branches = Vec::new();
        let mut else_branch = None;
        loop {
            if self.check(TokenType::Line) {
                self.error("Expected '(' after 'if'");
            }
            self.consume(TokenType::LeftParen, "Expected '(' after 'if'");
            let condition = self.expression();
            self.consume(TokenType::RightParen, "Expected ')' after if condition");
            branches.push((start, condition, Box::new(self.statement())));

            if !self.match_token(TokenType::Else) {
                break;
            }
            if self.check(TokenType::Line) {
                self.error("Expected statement after 'else'");
            }
            start = self.current.span.start;
            if !self.match_token(TokenType::If) {
                else_branch = Some(self.statement().into());
                break;
            }
            if self.limits.count_chains && !self.enter(ELSE_IF_COST) {
                break;
            }
        }
        self.depth = depth;

        let end = self.previous.span.end;
        let (start, condition, then_branch) = branches.remove(0);
        for (start, condition, then_branch) in branches.into_iter().rev() {
            else_branch = Some(Link::from(Stmt {
                kind: StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                },
                span: Span::new(start, end),
            }));
        }
        Stmt {
            kind: StmtKind::If {
                condition,
                then_branch,
                else_branch,
            },
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn while_statement(&mut self, start: usize) -> Stmt {
        if self.check(TokenType::Line) {
            self.error("Newline not allowed after 'while'");
        }
        self.consume(TokenType::LeftParen, "Expected '(' after 'while'");
        let condition = self.expression();
        self.consume(TokenType::RightParen, "Expected ')' after while condition");
        let body = Box::new(self.statement());
        let end = self.previous.span.end;
        Stmt {
            kind: StmtKind::While { condition, body },
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn for_statement(&mut self, start: usize) -> Stmt {
        log::trace!("parser: for_statement at byte {start}");
        if self.check(TokenType::Line) {
            self.error("Newline not allowed after 'for'");
        }
        self.consume(TokenType::LeftParen, "Expected '(' after 'for'");
        self.consume(TokenType::Name, "Expected variable name in for loop");
        let variable = self.previous.lexeme.clone();
        let variable_span = self.previous.span;

        if self.check(TokenType::Line) {
            self.error("Newline not allowed before 'in'");
        }
        self.consume(TokenType::In, "Expected 'in' after for loop variable");
        self.ignore_newlines();

        let sequence = self.expression();
        self.consume(TokenType::RightParen, "Expected ')' after for loop");

        let body = Box::new(self.statement());
        let end = self.previous.span.end;
        Stmt {
            kind: StmtKind::For {
                variable,
                variable_span,
                sequence,
                body,
            },
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn block_statement(&mut self, start: usize) -> Stmt {
        let defs = self.parse_block_body();
        let end = self.previous.span.end;
        Stmt {
            kind: StmtKind::Block(defs),
            span: Span::new(start, end),
        }
    }

    /// Parse the body of a `{ ... }` block (after the opening brace has been consumed).
    fn parse_block_body(&mut self) -> Vec<Definition> {
        let mut defs = Vec::new();

        if self.check(TokenType::RightBrace) {
            self.consume(TokenType::RightBrace, "Expected '}' after block");
            return defs;
        }

        if !self.match_token(TokenType::Line) {
            // Single statement or expression on same line as `{`.
            // Use `statement()` rather than `expression()` so that keywords
            // like `return`, `break`, and `continue` are valid here, e.g.
            // `if (cond) { return value }`.
            defs.push(self.statement_definition());
            self.consume(TokenType::RightBrace, "Expected '}' after block");
            return defs;
        }

        while self.match_token(TokenType::Line) {}

        if self.check(TokenType::RightBrace) {
            self.consume(TokenType::RightBrace, "Expected '}' after block");
            return defs;
        }

        while !self.check(TokenType::RightBrace) && !self.check(TokenType::Eof) {
            defs.push(self.definition());
            self.consume_line("Expected newline after statement");
        }
        self.consume(TokenType::RightBrace, "Expected '}' after block");
        defs
    }

    #[inline(never)]
    fn var_declaration(&mut self) -> VarDecl {
        let start = self.previous.span.start; // 'var' was already consumed
        self.consume(TokenType::Name, "Expected variable name");
        let name = self.previous.lexeme.clone();
        let name_span = self.previous.span;

        if name.len() > 64 {
            self.error("Variable name cannot be longer than 64 characters.");
        }

        let initializer = if self.match_token(TokenType::Eq) {
            self.ignore_newlines();
            Some(self.expression())
        } else {
            None
        };

        let end = self.previous.span.end;
        VarDecl {
            name,
            name_span,
            initializer,
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn import_statement(&mut self) -> ImportStmt {
        let start = self.previous.span.start;
        self.ignore_newlines();
        self.consume(TokenType::String, "Expected module name after 'import'");
        let module_name = self.previous.lexeme.clone();
        let module_span = self.previous.span;

        let mut variables = Vec::new();
        if self.match_token(TokenType::For) {
            loop {
                self.ignore_newlines();
                let var_start = self.current.span.start;
                self.consume(TokenType::Name, "Expected variable name");
                let name = self.previous.lexeme.clone();
                let name_span = self.previous.span;

                let (alias, alias_span) = if self.match_token(TokenType::As) {
                    self.consume(TokenType::Name, "Expected variable name after 'as'");
                    (Some(self.previous.lexeme.clone()), Some(self.previous.span))
                } else {
                    (None, None)
                };

                let var_end = self.previous.span.end;
                variables.push(ImportVariable {
                    name,
                    name_span,
                    alias,
                    alias_span,
                    span: Span::new(var_start, var_end),
                });

                if !self.match_token(TokenType::Comma) {
                    break;
                }
                self.ignore_newlines();
            }
        }

        let end = self.previous.span.end;
        ImportStmt {
            module_name,
            module_span,
            variables,
            span: Span::new(start, end),
        }
    }

    // ---- Classes ----

    fn nested_class(&mut self, is_foreign: bool) -> ClassDecl {
        // Going too deep leaves only EOF, so this is safe to continue with.
        self.enter(CLASS_COST);
        let class = self.class_declaration(is_foreign);
        self.depth -= CLASS_COST;
        class
    }

    #[inline(never)]
    fn class_declaration(&mut self, is_foreign: bool) -> ClassDecl {
        log::trace!("parser: class_declaration is_foreign={is_foreign}");
        let start = self.previous.span.start;

        if self.check(TokenType::Line) {
            self.error("Expected class name");
        }
        self.advance();
        if self.previous.token_type != TokenType::Name
            && self.previous.token_type != TokenType::Field
            && self.previous.token_type != TokenType::StaticField
        {
            self.error("Expected class name");
        }
        let name = self.previous.lexeme.clone();
        let name_span = self.previous.span;

        if name.len() > 64 {
            self.error("Variable name cannot be longer than 64 characters.");
        }

        let superclass = if self.match_token(TokenType::Is) {
            self.is_superclass = true;
            Some(self.expression())
        } else {
            None
        };

        self.consume(TokenType::LeftBrace, "Expected '{' after class declaration");
        while self.match_token(TokenType::Line) {}

        let saved_in_class = self.in_class;
        self.in_class = true;

        let mut methods = Vec::new();
        while !self.match_token(TokenType::RightBrace) {
            if self.check(TokenType::Eof) {
                self.error("Unexpected end of file in class body");
                break;
            }
            if let Some(method) = self.class_method() {
                methods.push(method);
            } else {
                // class_method() returned None without advancing — step past the
                // offending token so we don't spin forever on the same input.
                // Use a raw single-step advance rather than advance(), which loops
                // over Error tokens and would accidentally consume the next valid
                // token (e.g. the closing `}`) as well.
                self.panic_mode = false;
                if !self.check(TokenType::RightBrace) && !self.check(TokenType::Eof) {
                    self.previous = core::mem::replace(&mut self.current, self.lexer.scan_token());
                    if self.previous.token_type == TokenType::Error {
                        let msg = self.previous.lexeme.clone();
                        let span = self.previous.span;
                        self.diagnostics.push(Diagnostic::error(msg, span));
                    }
                }
            }
            self.panic_mode = false;
            while self.match_token(TokenType::Line) {}
        }

        self.in_class = saved_in_class;

        let end = self.previous.span.end;
        ClassDecl {
            name,
            name_span,
            is_foreign,
            superclass,
            methods,
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn class_method(&mut self) -> Option<MethodDef> {
        log::trace!(
            "parser: class_method at byte {} (token={:?})",
            self.current.span.start,
            self.current.token_type
        );
        let start = self.current.span.start;

        // Parse attributes
        let mut attributes = Vec::new();
        while self.check(TokenType::Hash) {
            attributes.push(self.parse_attribute()?);
            while self.match_token(TokenType::Line) {}
        }

        let is_foreign = self.match_token(TokenType::Foreign);
        let is_static = self.match_token(TokenType::Static);
        let is_constructor = self.match_token(TokenType::Construct);

        // Detect both orderings of the invalid combination
        if is_constructor && self.check(TokenType::Static) {
            self.advance();
            self.error("A constructor cannot be static");
        }
        if is_static && is_constructor {
            self.error("A constructor cannot be static");
        }

        let signature = self.method_signature(is_constructor)?;

        // Parse body (foreign methods have no body)
        let body = if is_foreign {
            // If a body is provided for a foreign method, report an error and skip it.
            if self.check(TokenType::LeftBrace) {
                self.error("A foreign method must not have a body.");
                self.advance(); // consume '{'
                let mut depth = 1u32;
                while depth > 0 && !self.check(TokenType::Eof) {
                    if self.check(TokenType::LeftBrace) {
                        depth += 1;
                    } else if self.check(TokenType::RightBrace) {
                        depth -= 1;
                    }
                    self.advance();
                }
            }
            None
        } else {
            self.consume(TokenType::LeftBrace, "Expected '{' to begin method body");
            Some(self.parse_method_body())
        };

        let end = self.previous.span.end;
        Some(MethodDef {
            attributes,
            is_static,
            is_foreign,
            is_constructor,
            signature,
            body,
            span: Span::new(start, end),
        })
    }

    #[inline(never)]
    fn method_signature(&mut self, is_constructor: bool) -> Option<MethodSignature> {
        let current_type = self.current.token_type;
        match current_type {
            // Plain identifiers, _field-style names, and __static-field-style names
            // are all valid method name tokens in a class body.
            TokenType::Name | TokenType::Field | TokenType::StaticField => {
                self.advance();
                let method_name = self.previous.lexeme.clone();
                let method_span = self.previous.span;

                if method_name.len() > 64 {
                    self.error("Method name cannot be longer than 64 characters");
                }

                if is_constructor && self.match_token(TokenType::Eq) {
                    self.error("A constructor cannot be a setter");
                    // Try to consume the rest to recover
                    let _ = self.match_token(TokenType::LeftParen);
                    let _ = self.match_token(TokenType::Name);
                    let _ = self.match_token(TokenType::RightParen);
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Initializer {
                            name: method_name,
                            params: Vec::new(),
                        },
                        span: Span::new(method_span.start, end),
                    })
                } else if !is_constructor && self.match_token(TokenType::Eq) {
                    // Setter
                    self.consume(TokenType::LeftParen, "Expected '(' after '='");
                    self.consume(TokenType::Name, "Expected parameter name");
                    let param = Param {
                        name: self.previous.lexeme.clone(),
                        span: self.previous.span,
                    };
                    self.consume(TokenType::RightParen, "Expected ')' after parameter");
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Setter {
                            name: method_name,
                            param,
                        },
                        span: Span::new(method_span.start, end),
                    })
                } else if self.check(TokenType::LeftParen) {
                    let params = self.parse_parameter_list();
                    let end = self.previous.span.end;
                    if is_constructor {
                        Some(MethodSignature {
                            kind: SignatureKind::Initializer {
                                name: method_name,
                                params,
                            },
                            span: Span::new(method_span.start, end),
                        })
                    } else {
                        Some(MethodSignature {
                            kind: SignatureKind::Method {
                                name: method_name,
                                params,
                            },
                            span: Span::new(method_span.start, end),
                        })
                    }
                } else if is_constructor {
                    self.error("A constructor must have a parameter list");
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Initializer {
                            name: method_name,
                            params: Vec::new(),
                        },
                        span: Span::new(method_span.start, end),
                    })
                } else {
                    // Getter
                    Some(MethodSignature {
                        kind: SignatureKind::Getter(method_name),
                        span: method_span,
                    })
                }
            }
            TokenType::LeftBracket => {
                if is_constructor {
                    self.error("A constructor cannot be a subscript operator");
                }
                self.advance();
                let bracket_start = self.previous.span.start;
                let params = self.parse_subscript_params();

                if params.is_empty() {
                    self.error("Subscript must have at least one parameter");
                }

                if self.match_token(TokenType::Eq) {
                    self.consume(TokenType::LeftParen, "Expected '(' after '='");
                    self.consume(TokenType::Name, "Expected parameter name");
                    let value_param = Param {
                        name: self.previous.lexeme.clone(),
                        span: self.previous.span,
                    };
                    self.consume(TokenType::RightParen, "Expected ')' after parameter");
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::SubscriptSetter {
                            params,
                            value_param,
                        },
                        span: Span::new(bracket_start, end),
                    })
                } else {
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Subscript { params },
                        span: Span::new(bracket_start, end),
                    })
                }
            }
            // Unary operators
            TokenType::Bang | TokenType::Tilde => {
                if is_constructor {
                    self.error("A constructor cannot be a unary operator");
                }
                self.advance();
                let op_name = self.previous.lexeme.clone();
                let op_span = self.previous.span;
                Some(MethodSignature {
                    kind: SignatureKind::Getter(op_name),
                    span: op_span,
                })
            }
            // Binary operators (always binary)
            TokenType::Plus
            | TokenType::Slash
            | TokenType::Percent
            | TokenType::Amp
            | TokenType::Pipe
            | TokenType::Caret
            | TokenType::LtLt
            | TokenType::GtGt
            | TokenType::Lt
            | TokenType::Gt
            | TokenType::LtEq
            | TokenType::GtEq
            | TokenType::EqEq
            | TokenType::BangEq
            | TokenType::DotDot
            | TokenType::DotDotDot
            | TokenType::Is => {
                if is_constructor {
                    self.error("A constructor cannot be an infix operator");
                }
                self.advance();
                let op_name = self.previous.lexeme.clone();
                let op_start = self.previous.span.start;
                self.consume(TokenType::LeftParen, "Expected '(' after operator");
                self.consume(TokenType::Name, "Expected parameter name");
                let param = Param {
                    name: self.previous.lexeme.clone(),
                    span: self.previous.span,
                };
                self.consume(TokenType::RightParen, "Expected ')' after parameter");
                let end = self.previous.span.end;
                Some(MethodSignature {
                    kind: SignatureKind::Method {
                        name: op_name,
                        params: vec![param],
                    },
                    span: Span::new(op_start, end),
                })
            }
            // Minus and Star can be unary or binary
            TokenType::Minus | TokenType::Star => {
                if is_constructor {
                    self.error("A constructor cannot be an operator");
                }
                self.advance();
                let op_name = self.previous.lexeme.clone();
                let op_start = self.previous.span.start;
                if self.match_token(TokenType::LeftParen) {
                    self.consume(TokenType::Name, "Expected parameter name");
                    let param = Param {
                        name: self.previous.lexeme.clone(),
                        span: self.previous.span,
                    };
                    self.consume(TokenType::RightParen, "Expected ')' after parameter");
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Method {
                            name: op_name,
                            params: vec![param],
                        },
                        span: Span::new(op_start, end),
                    })
                } else {
                    let end = self.previous.span.end;
                    Some(MethodSignature {
                        kind: SignatureKind::Getter(op_name),
                        span: Span::new(op_start, end),
                    })
                }
            }
            _ => {
                self.error("Expected method name");
                None
            }
        }
    }

    #[inline(never)]
    fn parse_method_body(&mut self) -> MethodBody {
        log::trace!(
            "parser: parse_method_body (token={:?})",
            self.current.token_type
        );
        // Check if empty: { }
        if self.check(TokenType::RightBrace) {
            self.consume(TokenType::RightBrace, "Expected '}' after method body");
            return MethodBody::Block(Vec::new());
        }

        if self.match_token(TokenType::Line) {
            // Statement body
            while self.match_token(TokenType::Line) {}
            let mut defs = Vec::new();
            while !self.check(TokenType::RightBrace) && !self.check(TokenType::Eof) {
                defs.push(self.definition());
                self.consume_line("Expected newline after statement");
            }
            self.consume(TokenType::RightBrace, "Expected '}' after method body");
            MethodBody::Block(defs)
        } else {
            // Expression body
            let expr = self.expression();
            self.consume(TokenType::RightBrace, "Expected '}' after method body");
            MethodBody::Expression(expr)
        }
    }

    fn parse_parameter_list(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        if !self.check(TokenType::LeftParen) {
            return params;
        }
        self.consume(TokenType::LeftParen, "Expected '(' after method name");
        self.ignore_newlines();

        if !self.check(TokenType::RightParen) {
            loop {
                self.ignore_newlines();
                self.consume(TokenType::Name, "Expected parameter name");
                let param = Param {
                    name: self.previous.lexeme.clone(),
                    span: self.previous.span,
                };
                if params.iter().any(|p: &Param| p.name == param.name) {
                    self.error("Variable is already declared in this scope.");
                }
                params.push(param);
                if params.len() > 16 {
                    self.error("Cannot have more than 16 parameters");
                    break;
                }
                if !self.match_token(TokenType::Comma) {
                    break;
                }
            }
        }
        self.consume(TokenType::RightParen, "Expected ')' after parameters");
        params
    }

    fn parse_subscript_params(&mut self) -> Vec<Param> {
        let mut params = Vec::new();
        if !self.check(TokenType::RightBracket) {
            loop {
                self.ignore_newlines();
                self.consume(TokenType::Name, "Expected parameter name");
                let param = Param {
                    name: self.previous.lexeme.clone(),
                    span: self.previous.span,
                };
                if params.iter().any(|p: &Param| p.name == param.name) {
                    self.error("Variable is already declared in this scope.");
                }
                params.push(param);
                if params.len() > 16 {
                    self.error("Cannot have more than 16 parameters");
                    break;
                }
                if !self.match_token(TokenType::Comma) {
                    break;
                }
            }
        }
        self.consume(
            TokenType::RightBracket,
            "Expected ']' after subscript parameters",
        );
        params
    }

    // ---- Attributes ----

    #[inline(never)]
    fn parse_attribute(&mut self) -> Option<Attribute> {
        if !self.match_token(TokenType::Hash) {
            return None;
        }
        let start = self.previous.span.start;
        let is_runtime = self.match_token(TokenType::Bang);

        if self.match_token(TokenType::Name) {
            let name = self.previous.lexeme.clone();

            if self.match_token(TokenType::LeftParen) {
                // Grouped attribute: #group(key=value, ...)
                while self.match_token(TokenType::Line) {}

                if self.match_token(TokenType::RightParen) {
                    self.error("Expected attributes in group, group cannot be empty.");
                    let end = self.previous.span.end;
                    return Some(Attribute {
                        is_runtime,
                        kind: AttributeKind::Group {
                            group: name,
                            entries: Vec::new(),
                        },
                        span: Span::new(start, end),
                    });
                }

                let mut entries = Vec::new();
                loop {
                    let entry_start = self.current.span.start;
                    self.consume(TokenType::Name, "Expect name for attribute key.");
                    let key = self.previous.lexeme.clone();
                    let key_span = self.previous.span;

                    let value = if self.match_token(TokenType::Eq) {
                        Some(self.parse_attribute_value())
                    } else {
                        None
                    };

                    let entry_end = self.previous.span.end;
                    entries.push(AttributeEntry {
                        key,
                        key_span,
                        value,
                        span: Span::new(entry_start, entry_end),
                    });

                    while self.current.token_type == TokenType::Line {
                        self.advance();
                    }
                    if !self.match_token(TokenType::Comma) {
                        break;
                    }
                    while self.current.token_type == TokenType::Line {
                        self.advance();
                    }
                }
                while self.current.token_type == TokenType::Line {
                    self.advance();
                }
                self.consume(
                    TokenType::RightParen,
                    "Expected ')' after grouped attributes.",
                );

                let end = self.previous.span.end;
                Some(Attribute {
                    is_runtime,
                    kind: AttributeKind::Group {
                        group: name,
                        entries,
                    },
                    span: Span::new(start, end),
                })
            } else {
                // Simple attribute: #key or #key = value
                let value = if self.match_token(TokenType::Eq) {
                    Some(self.parse_attribute_value())
                } else {
                    None
                };

                let end = self.previous.span.end;
                Some(Attribute {
                    is_runtime,
                    kind: AttributeKind::Simple { key: name, value },
                    span: Span::new(start, end),
                })
            }
        } else {
            self.error("Expect an attribute definition after #.");
            None
        }
    }

    fn parse_attribute_value(&mut self) -> AttributeValue {
        if self.match_token(TokenType::False) {
            AttributeValue::Bool(false)
        } else if self.match_token(TokenType::True) {
            AttributeValue::Bool(true)
        } else if self.match_token(TokenType::Number) {
            let num = self.previous.number_value.unwrap_or(0.0);
            AttributeValue::Number(num)
        } else if self.match_token(TokenType::String) {
            AttributeValue::String(self.previous.lexeme.clone())
        } else if self.match_token(TokenType::Name) {
            AttributeValue::Name(self.previous.lexeme.clone())
        } else {
            self.error("Expect a Bool, Num, String or Identifier literal for an attribute value.");
            self.advance();
            AttributeValue::Bool(false)
        }
    }

    // ---- Expressions (Pratt parser) ----

    fn expression(&mut self) -> Expr {
        log::trace!(
            "parser: expression at byte {} (token={:?})",
            self.current.span.start,
            self.current.token_type
        );
        self.parse_precedence(Precedence::Lowest)
    }

    fn parse_precedence(&mut self, precedence: Precedence) -> Expr {
        // Measure this expression alone: only what is inside it gets deeper
        // when an infix operator wraps it.
        let outer_deepest = core::mem::replace(&mut self.deepest, 0);
        let expr = if self.enter(EXPRESSION_COST) {
            self.parse_precedence_inner(precedence)
        } else {
            Expr {
                kind: ExprKind::Null,
                span: Span::point(self.current.span.start),
            }
        };
        self.depth -= EXPRESSION_COST;
        self.deepest = self.deepest.max(outer_deepest);
        expr
    }

    fn parse_precedence_inner(&mut self, precedence: Precedence) -> Expr {
        self.advance();
        let is_superclass = core::mem::take(&mut self.is_superclass);

        let can_assign = precedence as u8 <= Precedence::Conditional as u8;

        // Parse prefix
        let mut left = match self.previous.token_type {
            TokenType::Number => self.number_literal(),
            TokenType::True => {
                let span = self.previous.span;
                Expr {
                    kind: ExprKind::Bool(true),
                    span,
                }
            }
            TokenType::False => {
                let span = self.previous.span;
                Expr {
                    kind: ExprKind::Bool(false),
                    span,
                }
            }
            TokenType::Null => {
                let span = self.previous.span;
                Expr {
                    kind: ExprKind::Null,
                    span,
                }
            }
            TokenType::String => self.string_literal(),
            TokenType::Interpolation => self.string_interpolation(),
            // The `{` in `class A is b {` starts the class. It isn't a block argument.
            TokenType::Name if is_superclass && self.check(TokenType::LeftBrace) => Expr {
                kind: ExprKind::Variable(self.previous.lexeme.clone()),
                span: self.previous.span,
            },
            TokenType::Name => self.variable_expr(can_assign),
            TokenType::Field => self.field_expr(can_assign),
            TokenType::StaticField => self.static_field_expr(can_assign),
            TokenType::This => self.this_expr(),
            TokenType::Super => self.super_expr(can_assign),
            TokenType::LeftParen => self.grouping_expr(),
            TokenType::LeftBracket => self.list_literal(),
            TokenType::LeftBrace => {
                self.depth += MAP_ENTRY_COST;
                let map = self.map_literal();
                self.depth -= MAP_ENTRY_COST;
                map
            }
            TokenType::Minus | TokenType::Bang | TokenType::Tilde => self.unary_expr(),
            _ => {
                let span = self.previous.span;
                self.error(&format!(
                    "Expected expression, found {:?} '{}'",
                    self.previous.token_type, self.previous.lexeme
                ));
                Expr {
                    kind: ExprKind::Null,
                    span,
                }
            }
        };

        // Parse infix
        while precedence <= get_precedence(self.current.token_type) {
            if self.limits.count_chains {
                self.deepest += CHAIN_COST;
                if !self.check_depth() {
                    break;
                }
            }
            self.advance();
            self.depth += OPERAND_COST;
            left = match self.previous.token_type {
                TokenType::Plus
                | TokenType::Minus
                | TokenType::Star
                | TokenType::Slash
                | TokenType::Percent
                | TokenType::EqEq
                | TokenType::BangEq
                | TokenType::Lt
                | TokenType::LtEq
                | TokenType::Gt
                | TokenType::GtEq
                | TokenType::Amp
                | TokenType::Pipe
                | TokenType::Caret
                | TokenType::LtLt
                | TokenType::GtGt
                | TokenType::DotDot
                | TokenType::DotDotDot => self.binary_expr(left),
                TokenType::Is => self.is_expr(left),
                TokenType::Question => self.conditional_expr(left),
                TokenType::AmpAmp => self.logical_and_expr(left),
                TokenType::PipePipe => self.logical_or_expr(left),
                TokenType::Dot => self.dot_expr(left, can_assign),
                TokenType::LeftParen => self.call_expr(left),
                TokenType::LeftBracket => self.subscript_expr(left, can_assign),
                _ => unreachable!("every token with a precedence is an infix operator"),
            };
            self.depth -= OPERAND_COST;
        }

        left
    }

    #[inline(never)]
    fn number_literal(&mut self) -> Expr {
        let span = self.previous.span;
        let value = self.previous.number_value.unwrap_or(0.0);
        Expr {
            kind: ExprKind::Number(value),
            span,
        }
    }

    #[inline(never)]
    fn string_literal(&mut self) -> Expr {
        let span = self.previous.span;
        let bytes = self.previous.string_bytes.clone().unwrap_or_default();
        Expr {
            kind: ExprKind::String(bytes),
            span,
        }
    }

    #[inline(never)]
    fn string_interpolation(&mut self) -> Expr {
        let start = self.previous.span.start;
        let mut parts = Vec::new();

        // First string segment
        let first_bytes = self.previous.string_bytes.clone().unwrap_or_default();
        parts.push(InterpolationPart::String(first_bytes));

        loop {
            // Parse interpolated expression
            self.ignore_newlines();
            let expr = self.expression();
            parts.push(InterpolationPart::Expr(expr));
            self.ignore_newlines();

            // Check for more interpolation segments
            if self.match_token(TokenType::Interpolation) {
                let bytes = self.previous.string_bytes.clone().unwrap_or_default();
                parts.push(InterpolationPart::String(bytes));
                continue;
            }

            break;
        }

        // Final string part
        self.consume(TokenType::String, "Expected end of string interpolation");
        let final_bytes = self.previous.string_bytes.clone().unwrap_or_default();
        parts.push(InterpolationPart::String(final_bytes));

        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::Interpolation(parts),
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn variable_expr(&mut self, can_assign: bool) -> Expr {
        let name = self.previous.lexeme.clone();
        let name_span = self.previous.span;

        // Check for implicit this calls inside classes
        if self.in_class && name.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            // Could be an implicit method call on `this`
            if self.match_token(TokenType::LeftParen) {
                // method(args)
                let args = self.parse_argument_list();
                let block_arg = if self.match_token(TokenType::LeftBrace) {
                    Some(Box::new(self.block_argument()))
                } else {
                    None
                };
                let end = self.previous.span.end;
                let expr = Expr {
                    kind: ExprKind::ImplicitThisCall {
                        method: name,
                        method_span: name_span,
                        args: Some(args),
                        block_arg,
                    },
                    span: Span::new(name_span.start, end),
                };
                self.allow_line_before_dot();
                return expr;
            } else if self.match_token(TokenType::LeftBrace) {
                // method { block }
                let block = self.block_argument();
                let end = self.previous.span.end;
                let expr = Expr {
                    kind: ExprKind::ImplicitThisCall {
                        method: name,
                        method_span: name_span,
                        args: None,
                        block_arg: Some(Box::new(block)),
                    },
                    span: Span::new(name_span.start, end),
                };
                self.allow_line_before_dot();
                return expr;
            } else if can_assign && self.match_token(TokenType::Eq) {
                // setter
                self.ignore_newlines();
                let value = self.expression();
                let end = value.span.end;
                return Expr {
                    kind: ExprKind::ImplicitThisSetter {
                        name,
                        name_span,
                        value: Box::new(value),
                    },
                    span: Span::new(name_span.start, end),
                };
            }
            // else: fall through — could be getter or module variable
            // We treat it as an ImplicitThisCall getter in the AST
            // OR just a regular variable — the analyzer will resolve
        }

        // Check for assignment
        if can_assign && self.match_token(TokenType::Eq) {
            let value = self.expression();
            let end = value.span.end;
            Expr {
                kind: ExprKind::Assign {
                    target: AssignTarget::Variable(name),
                    target_span: name_span,
                    value: Box::new(value),
                },
                span: Span::new(name_span.start, end),
            }
        } else {
            self.allow_line_before_dot();
            Expr {
                kind: ExprKind::Variable(name),
                span: name_span,
            }
        }
    }

    #[inline(never)]
    fn field_expr(&mut self, can_assign: bool) -> Expr {
        let name = self.previous.lexeme.clone();
        let name_span = self.previous.span;

        if can_assign && self.match_token(TokenType::Eq) {
            let value = self.expression();
            let end = value.span.end;
            Expr {
                kind: ExprKind::Assign {
                    target: AssignTarget::Field(name),
                    target_span: name_span,
                    value: Box::new(value),
                },
                span: Span::new(name_span.start, end),
            }
        } else {
            self.allow_line_before_dot();
            Expr {
                kind: ExprKind::Field(name),
                span: name_span,
            }
        }
    }

    #[inline(never)]
    fn static_field_expr(&mut self, can_assign: bool) -> Expr {
        let name = self.previous.lexeme.clone();
        let name_span = self.previous.span;

        if can_assign && self.match_token(TokenType::Eq) {
            let value = self.expression();
            let end = value.span.end;
            Expr {
                kind: ExprKind::Assign {
                    target: AssignTarget::StaticField(name),
                    target_span: name_span,
                    value: Box::new(value),
                },
                span: Span::new(name_span.start, end),
            }
        } else {
            self.allow_line_before_dot();
            Expr {
                kind: ExprKind::StaticField(name),
                span: name_span,
            }
        }
    }

    fn this_expr(&mut self) -> Expr {
        let span = self.previous.span;
        Expr {
            kind: ExprKind::This,
            span,
        }
    }

    #[inline(never)]
    fn super_expr(&mut self, can_assign: bool) -> Expr {
        let start = self.previous.span.start;

        let method = if self.match_token(TokenType::Dot) {
            self.consume(TokenType::Name, "Expected method name after 'super.'");
            Some((self.previous.lexeme.clone(), self.previous.span))
        } else {
            None
        };
        let named = method.is_some();

        let mut expr = SuperExpr {
            method,
            args: None,
            block_arg: None,
            value: None,
        };
        if named && can_assign && self.match_token(TokenType::Eq) {
            self.ignore_newlines();
            expr.value = Some(Box::new(self.expression()));
        } else {
            if self.match_token(TokenType::LeftParen) {
                expr.args = Some(self.parse_argument_list());
            }
            if self.match_token(TokenType::LeftBrace) {
                expr.block_arg = Some(Box::new(self.block_argument()));
            }
        }

        let span = Span::new(start, self.previous.span.end);
        if named {
            self.allow_line_before_dot();
        }
        Expr {
            kind: ExprKind::Super(expr),
            span,
        }
    }

    #[inline(never)]
    fn grouping_expr(&mut self) -> Expr {
        let start = self.previous.span.start;
        let inner = self.expression();
        self.consume(TokenType::RightParen, "Expected ')' after expression");
        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::Grouping(Box::new(inner)),
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn list_literal(&mut self) -> Expr {
        let start = self.previous.span.start;
        let mut elements = Vec::new();

        loop {
            while self.match_token(TokenType::Line) {}
            if self.check(TokenType::RightBracket) {
                break;
            }
            elements.push(self.expression());
            if !self.match_token(TokenType::Comma) {
                break;
            }
        }
        while self.match_token(TokenType::Line) {}
        self.consume(TokenType::RightBracket, "Expected ']' after list elements");
        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::List(elements),
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn map_literal(&mut self) -> Expr {
        let start = self.previous.span.start;
        let mut entries = Vec::new();

        loop {
            while self.match_token(TokenType::Line) {}
            if self.check(TokenType::RightBrace) {
                break;
            }
            let entry_start = self.current.span.start;
            let key = self.parse_precedence(Precedence::Unary);
            self.consume(TokenType::Colon, "Expected ':' after map key");
            while self.match_token(TokenType::Line) {}
            let value = self.expression();
            let entry_end = self.previous.span.end;
            entries.push(MapEntry {
                key,
                value,
                span: Span::new(entry_start, entry_end),
            });
            if !self.match_token(TokenType::Comma) {
                break;
            }
        }
        while self.match_token(TokenType::Line) {}
        self.consume(TokenType::RightBrace, "Expected '}' after map entries");
        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::Map(entries),
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn unary_expr(&mut self) -> Expr {
        let op_type = self.previous.token_type;
        let op_span = self.previous.span;
        let op = match op_type {
            TokenType::Minus => UnaryOp::Negate,
            TokenType::Bang => UnaryOp::Not,
            TokenType::Tilde => UnaryOp::BitwiseNot,
            _ => unreachable!(),
        };
        let operand = self.parse_precedence(Precedence::Unary);
        let span = Span::new(op_span.start, operand.span.end);
        Expr {
            kind: ExprKind::Unary {
                op,
                op_span,
                operand: Box::new(operand),
            },
            span,
        }
    }

    #[inline(never)]
    fn binary_expr(&mut self, left: Expr) -> Expr {
        let op_type = self.previous.token_type;
        let op_span = self.previous.span;

        // Allow newlines after binary operators for multiline expressions
        self.ignore_newlines();

        let op = match op_type {
            TokenType::Plus => BinaryOp::Add,
            TokenType::Minus => BinaryOp::Subtract,
            TokenType::Star => BinaryOp::Multiply,
            TokenType::Slash => BinaryOp::Divide,
            TokenType::Percent => BinaryOp::Modulo,
            TokenType::Lt => BinaryOp::LessThan,
            TokenType::Gt => BinaryOp::GreaterThan,
            TokenType::LtEq => BinaryOp::LessEqual,
            TokenType::GtEq => BinaryOp::GreaterEqual,
            TokenType::EqEq => BinaryOp::Equal,
            TokenType::BangEq => BinaryOp::NotEqual,
            TokenType::Amp => BinaryOp::BitwiseAnd,
            TokenType::Pipe => BinaryOp::BitwiseOr,
            TokenType::Caret => BinaryOp::BitwiseXor,
            TokenType::LtLt => BinaryOp::LeftShift,
            TokenType::GtGt => BinaryOp::RightShift,
            TokenType::DotDot => BinaryOp::Range,
            TokenType::DotDotDot => BinaryOp::RangeInclusive,
            _ => unreachable!(),
        };

        let precedence = get_precedence(op_type);
        let right = self.parse_precedence(precedence.next());
        let span = Span::new(left.span.start, right.span.end);
        Expr {
            kind: ExprKind::Binary {
                left: left.into(),
                op,
                op_span,
                right: Box::new(right),
            },
            span,
        }
    }

    #[inline(never)]
    fn logical_and_expr(&mut self, left: Expr) -> Expr {
        self.ignore_newlines();
        let right = self.parse_precedence(Precedence::LogicalAnd.next());
        let span = Span::new(left.span.start, right.span.end);
        Expr {
            kind: ExprKind::LogicalAnd {
                left: left.into(),
                right: Box::new(right),
            },
            span,
        }
    }

    #[inline(never)]
    fn logical_or_expr(&mut self, left: Expr) -> Expr {
        self.ignore_newlines();
        let right = self.parse_precedence(Precedence::LogicalOr.next());
        let span = Span::new(left.span.start, right.span.end);
        Expr {
            kind: ExprKind::LogicalOr {
                left: left.into(),
                right: Box::new(right),
            },
            span,
        }
    }

    #[inline(never)]
    fn is_expr(&mut self, left: Expr) -> Expr {
        self.ignore_newlines();
        let type_expr = self.parse_precedence(Precedence::Is.next());
        let span = Span::new(left.span.start, type_expr.span.end);
        Expr {
            kind: ExprKind::Is {
                value: left.into(),
                type_expr: Box::new(type_expr),
            },
            span,
        }
    }

    #[inline(never)]
    fn conditional_expr(&mut self, condition: Expr) -> Expr {
        self.ignore_newlines();
        let then_expr = self.parse_precedence(Precedence::Conditional);
        self.consume(
            TokenType::Colon,
            "Expect ':' after then branch of conditional operator.",
        );
        self.ignore_newlines();
        let else_expr = self.parse_precedence(Precedence::Assignment);
        let span = Span::new(condition.span.start, else_expr.span.end);
        Expr {
            kind: ExprKind::Conditional {
                condition: condition.into(),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
            span,
        }
    }

    #[inline(never)]
    fn dot_expr(&mut self, receiver: Expr, can_assign: bool) -> Expr {
        let receiver_start = receiver.span.start;
        self.ignore_newlines();
        self.advance();
        // Unlike upstream, methods can have names such as `_foo`. Those can only be
        // called with parentheses, because `a._foo` is a mistake for a field.
        let is_name = match self.previous.token_type {
            TokenType::Name => true,
            TokenType::Field | TokenType::StaticField => self.check(TokenType::LeftParen),
            _ => false,
        };
        if !is_name {
            self.error("Expected method name after '.'");
        }
        let method = self.previous.lexeme.clone();
        let method_span = self.previous.span;

        if method.len() > 64 {
            self.error("Method name cannot be longer than 64 characters");
        }

        if self.match_token(TokenType::LeftParen) {
            let args = self.parse_argument_list();
            let block_arg = if self.match_token(TokenType::LeftBrace) {
                Some(Box::new(self.block_argument()))
            } else {
                None
            };
            let end = self.previous.span.end;
            let expr = Expr {
                kind: ExprKind::DotCall {
                    receiver: receiver.into(),
                    method,
                    method_span,
                    args: Some(args),
                    block_arg,
                },
                span: Span::new(receiver_start, end),
            };
            self.allow_line_before_dot();
            expr
        } else if self.match_token(TokenType::LeftBrace) {
            let block = self.block_argument();
            let end = self.previous.span.end;
            let expr = Expr {
                kind: ExprKind::DotCall {
                    receiver: receiver.into(),
                    method,
                    method_span,
                    args: None,
                    block_arg: Some(Box::new(block)),
                },
                span: Span::new(receiver_start, end),
            };
            self.allow_line_before_dot();
            expr
        } else if can_assign && self.match_token(TokenType::Eq) {
            self.ignore_newlines();
            let value = self.expression();
            let end = value.span.end;
            Expr {
                kind: ExprKind::SetterCall {
                    receiver: receiver.into(),
                    name: method,
                    name_span: method_span,
                    value: Box::new(value),
                },
                span: Span::new(receiver_start, end),
            }
        } else {
            // Getter
            let end = method_span.end;
            let expr = Expr {
                kind: ExprKind::DotCall {
                    receiver: receiver.into(),
                    method,
                    method_span,
                    args: None,
                    block_arg: None,
                },
                span: Span::new(receiver_start, end),
            };
            self.allow_line_before_dot();
            expr
        }
    }

    #[inline(never)]
    fn call_expr(&mut self, callee: Expr) -> Expr {
        let start = callee.span.start;
        let args = self.parse_argument_list();
        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::Call {
                callee: callee.into(),
                args,
            },
            span: Span::new(start, end),
        }
    }

    #[inline(never)]
    fn subscript_expr(&mut self, receiver: Expr, can_assign: bool) -> Expr {
        let start = receiver.span.start;
        self.ignore_newlines();
        let mut args = Vec::new();
        if !self.check(TokenType::RightBracket) {
            loop {
                args.push(self.expression());
                if args.len() > 16 {
                    self.error("Cannot have more than 16 subscript arguments");
                    break;
                }
                self.ignore_newlines();
                if !self.match_token(TokenType::Comma) {
                    break;
                }
                self.ignore_newlines();
            }
        } else {
            self.error("Subscript cannot be empty");
        }
        self.ignore_newlines();
        self.consume(TokenType::RightBracket, "Expected ']' after subscript");

        if can_assign && self.match_token(TokenType::Eq) {
            let value = self.expression();
            let end = value.span.end;
            let expr = Expr {
                kind: ExprKind::SubscriptAssign {
                    receiver: receiver.into(),
                    args,
                    value: Box::new(value),
                },
                span: Span::new(start, end),
            };
            self.allow_line_before_dot();
            expr
        } else {
            let end = self.previous.span.end;
            let expr = Expr {
                kind: ExprKind::Subscript {
                    receiver: receiver.into(),
                    args,
                },
                span: Span::new(start, end),
            };
            self.allow_line_before_dot();
            expr
        }
    }

    fn parse_argument_list(&mut self) -> Vec<Expr> {
        self.depth += ARGUMENT_COST;
        let args = self.parse_argument_list_inner();
        self.depth -= ARGUMENT_COST;
        args
    }

    #[inline(never)]
    fn parse_argument_list_inner(&mut self) -> Vec<Expr> {
        let mut args = Vec::new();
        self.ignore_newlines();
        if !self.check(TokenType::RightParen) {
            loop {
                args.push(self.expression());
                if args.len() > 16 {
                    self.error("Cannot have more than 16 arguments");
                    break;
                }
                self.ignore_newlines();
                if !self.match_token(TokenType::Comma) {
                    break;
                }
                self.ignore_newlines();
            }
        }
        self.ignore_newlines();
        self.consume(TokenType::RightParen, "Expected ')' after arguments");
        args
    }

    fn block_argument(&mut self) -> Expr {
        let expr = if self.enter(BLOCK_ARGUMENT_COST) {
            self.block_argument_inner()
        } else {
            Expr {
                kind: ExprKind::Null,
                span: self.previous.span,
            }
        };
        self.depth -= BLOCK_ARGUMENT_COST;
        expr
    }

    #[inline(never)]
    fn block_argument_inner(&mut self) -> Expr {
        let start = self.previous.span.start;

        // Parse parameters: { |a, b| body }
        let mut params = Vec::new();
        if self.match_token(TokenType::Pipe) {
            while self.match_token(TokenType::Line) {}
            while !self.check(TokenType::Pipe) && !self.check(TokenType::Eof) {
                self.consume(TokenType::Name, "Expected parameter name");
                params.push(Param {
                    name: self.previous.lexeme.clone(),
                    span: self.previous.span,
                });
                if params.len() > 16 {
                    self.error("Cannot have more than 16 parameters");
                    break;
                }
                if !self.check(TokenType::Pipe) {
                    self.consume(TokenType::Comma, "Expected ',' between parameters");
                    while self.match_token(TokenType::Line) {}
                }
            }
            self.consume(TokenType::Pipe, "Expected '|' after block parameters");
        }

        let body = if self.match_token(TokenType::Line) {
            // Statement body
            while self.match_token(TokenType::Line) {}
            let mut defs = Vec::new();
            if !self.check(TokenType::RightBrace) {
                loop {
                    defs.push(self.definition());
                    self.consume_line("Expected newline after statement");
                    while self.match_token(TokenType::Line) {}
                    if self.check(TokenType::RightBrace) || self.check(TokenType::Eof) {
                        break;
                    }
                }
            }
            self.consume(TokenType::RightBrace, "Expected '}' after block body");
            BlockBody::Statements(defs)
        } else {
            // Expression body or empty
            if self.check(TokenType::RightBrace) {
                self.consume(TokenType::RightBrace, "Expected '}' after block body");
                BlockBody::Expression(Box::new(Expr {
                    kind: ExprKind::Null,
                    span: Span::new(start, self.previous.span.end),
                }))
            } else if matches!(
                self.current.token_type,
                TokenType::Return
                    | TokenType::Break
                    | TokenType::Continue
                    | TokenType::If
                    | TokenType::While
                    | TokenType::For
            ) {
                // Statement keyword in an inline block arg body — parse as a
                // statement rather than an expression, just like parse_block_body.
                let definition = self.statement_definition();
                self.consume(TokenType::RightBrace, "Expected '}' after block body");
                BlockBody::Statements(vec![definition])
            } else {
                let expr = self.expression();
                self.consume(TokenType::RightBrace, "Expected '}' after block body");
                BlockBody::Expression(Box::new(expr))
            }
        };

        let end = self.previous.span.end;
        Expr {
            kind: ExprKind::BlockArg(BlockExpr {
                params,
                body,
                span: Span::new(start, end),
            }),
            span: Span::new(start, end),
        }
    }
}
