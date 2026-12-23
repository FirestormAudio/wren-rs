//! Lexer for Wren source code.
//!
//! Tokenizer that converts Wren source text into a stream of tokens.
//! This is a standalone version — no dependency on `wren-core::Value`.

use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;

use crate::span::Span;

/// Token type enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TokenType {
    // Punctuation
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    LeftBrace,
    RightBrace,
    Colon,
    Dot,
    DotDot,
    DotDotDot,
    Comma,
    Star,
    Slash,
    Percent,
    Hash,
    Plus,
    Minus,
    LtLt,
    GtGt,
    Pipe,
    PipePipe,
    Caret,
    Amp,
    AmpAmp,
    Bang,
    Tilde,
    Question,
    Eq,
    Lt,
    Gt,
    LtEq,
    GtEq,
    EqEq,
    BangEq,

    // Keywords
    Break,
    Continue,
    Class,
    Construct,
    Else,
    False,
    For,
    Foreign,
    If,
    Import,
    As,
    In,
    Is,
    Null,
    Return,
    Static,
    Super,
    This,
    True,
    Var,
    While,

    // Literals and identifiers
    Field,
    StaticField,
    Name,
    Number,

    // String tokens
    String,
    Interpolation,

    // Special
    Line,
    Error,
    Eof,
}

impl TokenType {
    /// Human-readable name for the token type.
    pub fn name(self) -> &'static str {
        match self {
            TokenType::LeftParen => "(",
            TokenType::RightParen => ")",
            TokenType::LeftBracket => "[",
            TokenType::RightBracket => "]",
            TokenType::LeftBrace => "{",
            TokenType::RightBrace => "}",
            TokenType::Colon => ":",
            TokenType::Dot => ".",
            TokenType::DotDot => "..",
            TokenType::DotDotDot => "...",
            TokenType::Comma => ",",
            TokenType::Star => "*",
            TokenType::Slash => "/",
            TokenType::Percent => "%",
            TokenType::Hash => "#",
            TokenType::Plus => "+",
            TokenType::Minus => "-",
            TokenType::LtLt => "<<",
            TokenType::GtGt => ">>",
            TokenType::Pipe => "|",
            TokenType::PipePipe => "||",
            TokenType::Caret => "^",
            TokenType::Amp => "&",
            TokenType::AmpAmp => "&&",
            TokenType::Bang => "!",
            TokenType::Tilde => "~",
            TokenType::Question => "?",
            TokenType::Eq => "=",
            TokenType::Lt => "<",
            TokenType::Gt => ">",
            TokenType::LtEq => "<=",
            TokenType::GtEq => ">=",
            TokenType::EqEq => "==",
            TokenType::BangEq => "!=",
            TokenType::Break => "break",
            TokenType::Continue => "continue",
            TokenType::Class => "class",
            TokenType::Construct => "construct",
            TokenType::Else => "else",
            TokenType::False => "false",
            TokenType::For => "for",
            TokenType::Foreign => "foreign",
            TokenType::If => "if",
            TokenType::Import => "import",
            TokenType::As => "as",
            TokenType::In => "in",
            TokenType::Is => "is",
            TokenType::Null => "null",
            TokenType::Return => "return",
            TokenType::Static => "static",
            TokenType::Super => "super",
            TokenType::This => "this",
            TokenType::True => "true",
            TokenType::Var => "var",
            TokenType::While => "while",
            TokenType::Field => "field",
            TokenType::StaticField => "static field",
            TokenType::Name => "name",
            TokenType::Number => "number",
            TokenType::String => "string",
            TokenType::Interpolation => "interpolation",
            TokenType::Line => "newline",
            TokenType::Error => "error",
            TokenType::Eof => "eof",
        }
    }
}

/// A token from the source code, with full span information.
#[derive(Debug, Clone)]
pub struct Token {
    pub token_type: TokenType,
    /// The processed content of the token.
    /// For strings: decoded content (escape sequences resolved, quotes removed).
    /// For numbers: the source text.
    /// For identifiers/keywords: the source text.
    pub lexeme: String,
    pub line: usize,
    /// The byte offset span in the original source.
    pub span: Span,
    /// For number tokens: the parsed f64 value.
    pub number_value: Option<f64>,
    /// For string/interpolation tokens: the decoded bytes.
    pub string_bytes: Option<Vec<u8>>,
}

impl Token {
    pub fn new(token_type: TokenType, lexeme: String, line: usize, span: Span) -> Self {
        Self {
            token_type,
            lexeme,
            line,
            span,
            number_value: None,
            string_bytes: None,
        }
    }

    pub fn with_number(
        token_type: TokenType,
        lexeme: String,
        line: usize,
        span: Span,
        value: f64,
    ) -> Self {
        Self {
            token_type,
            lexeme,
            line,
            span,
            number_value: Some(value),
            string_bytes: None,
        }
    }

    pub fn with_string_bytes(
        token_type: TokenType,
        lexeme: String,
        line: usize,
        span: Span,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            token_type,
            lexeme,
            line,
            span,
            number_value: None,
            string_bytes: Some(bytes),
        }
    }
}

/// Lexer for tokenizing Wren source code.
pub struct Lexer<'src> {
    source: &'src str,
    bytes: &'src [u8],
    pub(crate) current: usize,
    token_start: usize,
    pub(crate) line: usize,
    interpolation_parens: Vec<usize>,
}

const MAX_INTERPOLATION_NESTING: usize = 8;

impl<'src> Lexer<'src> {
    /// Create a new lexer for the given source code.
    pub fn new(source: &'src str) -> Self {
        let bytes = source.as_bytes();
        // Skip UTF-8 BOM (EF BB BF) if present
        let current =
            if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
                3
            } else {
                0
            };

        Self {
            source,
            bytes,
            current,
            token_start: current,
            line: 1,
            interpolation_parens: Vec::new(),
        }
    }

    #[inline(always)]
    fn peek(&self) -> char {
        self.bytes.get(self.current).copied().unwrap_or(b'\0') as char
    }

    #[inline(always)]
    fn peek_next(&self) -> char {
        self.bytes.get(self.current + 1).copied().unwrap_or(b'\0') as char
    }

    #[inline(always)]
    fn peek_at(&self, n: usize) -> char {
        self.bytes.get(self.current + n).copied().unwrap_or(b'\0') as char
    }

    #[inline(always)]
    fn advance_char(&mut self) -> char {
        let c = self.peek();
        if c != '\0' {
            self.current += 1;
            if c == '\n' {
                self.line += 1;
            }
        }
        c
    }

    #[inline(always)]
    fn match_char(&mut self, expected: char) -> bool {
        if self.peek() == expected {
            self.advance_char();
            true
        } else {
            false
        }
    }

    fn skip_whitespace(&mut self) -> Option<Token> {
        loop {
            match self.peek() {
                ' ' | '\r' | '\t' => {
                    self.advance_char();
                }
                '/' if self.peek_next() == '/' => {
                    while self.peek() != '\n' && self.peek() != '\0' {
                        self.advance_char();
                    }
                }
                '/' if self.peek_next() == '*' => {
                    if !self.skip_block_comment() {
                        // Update token_start so the error span points to EOF (current
                        // line) rather than the stale position from the previous token.
                        self.token_start = self.current;
                        return Some(self.error_token("Unterminated block comment."));
                    }
                }
                _ => break,
            }
        }
        None
    }

    fn skip_block_comment(&mut self) -> bool {
        self.advance_char(); // /
        self.advance_char(); // *
        let mut nesting = 1;
        while nesting > 0 {
            if self.peek() == '\0' {
                return false;
            }
            if self.peek() == '/' && self.peek_next() == '*' {
                self.advance_char();
                self.advance_char();
                nesting += 1;
                continue;
            }
            if self.peek() == '*' && self.peek_next() == '/' {
                self.advance_char();
                self.advance_char();
                nesting -= 1;
                continue;
            }
            self.advance_char();
        }
        true
    }

    /// Skip the rest of the source, so that only `Eof` tokens follow.
    pub(crate) fn skip_to_end(&mut self) {
        self.current = self.bytes.len();
        self.interpolation_parens.clear();
    }

    fn make_token(&self, token_type: TokenType) -> Token {
        let lexeme = &self.source[self.token_start..self.current];
        let line = if token_type == TokenType::Line {
            self.line - 1
        } else {
            self.line
        };
        Token::new(
            token_type,
            String::from(lexeme),
            line,
            Span::new(self.token_start, self.current),
        )
    }

    fn error_token(&self, message: &str) -> Token {
        Token::new(
            TokenType::Error,
            String::from(message),
            self.line,
            Span::new(self.token_start, self.current),
        )
    }

    #[inline(always)]
    fn is_digit(c: char) -> bool {
        c.is_ascii_digit()
    }

    #[inline(always)]
    fn is_alpha(c: char) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_uppercase() || c == '_'
    }

    #[inline(always)]
    fn is_alnum(c: char) -> bool {
        Self::is_alpha(c) || Self::is_digit(c)
    }

    #[inline(always)]
    fn is_hex_digit(c: char) -> bool {
        c.is_ascii_hexdigit()
    }

    fn hex_value(c: char) -> Option<u32> {
        match c {
            '0'..='9' => Some((c as u32) - ('0' as u32)),
            'a'..='f' => Some((c as u32) - ('a' as u32) + 10),
            'A'..='F' => Some((c as u32) - ('A' as u32) + 10),
            _ => None,
        }
    }

    fn read_hex_escape(&mut self, num_digits: usize, description: &str) -> Result<u32, String> {
        let mut value: u32 = 0;
        for _ in 0..num_digits {
            let c = self.peek();
            if c == '"' || c == '\0' {
                return Err(format!("Incomplete {description} escape sequence."));
            }
            if let Some(digit) = Self::hex_value(c) {
                value = (value * 16) + digit;
                self.advance_char();
            } else {
                return Err(format!("Invalid {description} escape sequence."));
            }
        }
        Ok(value)
    }

    fn encode_utf8_bytes(code_point: u32, output: &mut Vec<u8>) {
        if code_point <= 0x7F {
            output.push(code_point as u8);
        } else if code_point <= 0x7FF {
            output.push(((code_point >> 6) | 0xC0) as u8);
            output.push(((code_point & 0x3F) | 0x80) as u8);
        } else if code_point <= 0xFFFF {
            output.push(((code_point >> 12) | 0xE0) as u8);
            output.push((((code_point >> 6) & 0x3F) | 0x80) as u8);
            output.push(((code_point & 0x3F) | 0x80) as u8);
        } else if code_point <= 0x10FFFF {
            output.push(((code_point >> 18) | 0xF0) as u8);
            output.push((((code_point >> 12) & 0x3F) | 0x80) as u8);
            output.push((((code_point >> 6) & 0x3F) | 0x80) as u8);
            output.push(((code_point & 0x3F) | 0x80) as u8);
        }
    }

    /// Convert bytes to a Latin-1 string (each byte 0-255 maps to Unicode U+0000 to U+00FF).
    pub fn bytes_to_latin1(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|&b| char::from_u32(b as u32).unwrap())
            .collect()
    }

    /// Convert a Latin-1 string back to bytes.
    pub fn latin1_to_bytes(s: &str) -> Vec<u8> {
        s.chars().map(|c| c as u8).collect()
    }

    fn number(&mut self) -> Token {
        let first_char = self
            .source
            .as_bytes()
            .get(self.token_start)
            .copied()
            .unwrap_or(0);
        if first_char == b'0' && (self.peek() == 'x' || self.peek() == 'X') {
            self.advance_char();
            let hex_start = self.current;
            while Self::is_hex_digit(self.peek()) {
                self.advance_char();
            }
            if self.current == hex_start {
                return self.error_token("Invalid hex literal");
            }
            let lexeme = &self.source[self.token_start..self.current];
            let hex_part = &self.source[hex_start..self.current];
            match u64::from_str_radix(hex_part, 16) {
                Ok(value) => {
                    let num = value as f64;
                    if num.is_infinite() {
                        return self.error_token("Number literal was too large");
                    }
                    return Token::with_number(
                        TokenType::Number,
                        String::from(lexeme),
                        self.line,
                        Span::new(self.token_start, self.current),
                        num,
                    );
                }
                Err(_) => return self.error_token("Number literal was too large"),
            }
        }

        while Self::is_digit(self.peek()) {
            self.advance_char();
        }
        if self.peek() == '.' && Self::is_digit(self.peek_next()) {
            self.advance_char();
            while Self::is_digit(self.peek()) {
                self.advance_char();
            }
        }
        if self.peek() == 'e' || self.peek() == 'E' {
            self.advance_char();
            if self.peek() == '+' || self.peek() == '-' {
                self.advance_char();
            }
            if !Self::is_digit(self.peek()) {
                return self.error_token("Invalid scientific notation");
            }
            while Self::is_digit(self.peek()) {
                self.advance_char();
            }
        }

        let lexeme = &self.source[self.token_start..self.current];
        match lexeme.parse::<f64>() {
            Ok(num) => {
                if num.is_infinite() {
                    self.error_token("Number literal was too large")
                } else {
                    Token::with_number(
                        TokenType::Number,
                        String::from(lexeme),
                        self.line,
                        Span::new(self.token_start, self.current),
                        num,
                    )
                }
            }
            Err(_) => self.error_token("Invalid number literal"),
        }
    }

    fn check_keyword(&self, start: usize, rest: &str, token_type: TokenType) -> TokenType {
        let length = rest.len() + start;
        if self.current - self.token_start == length {
            let lexeme = &self.source[self.token_start..self.current];
            if lexeme[start..] == *rest {
                return token_type;
            }
        }
        TokenType::Name
    }

    fn identifier_type(&self) -> TokenType {
        let lexeme = &self.source[self.token_start..self.current];
        if lexeme.is_empty() {
            return TokenType::Name;
        }
        match &lexeme.as_bytes()[0] {
            b'a' => self.check_keyword(1, "s", TokenType::As),
            b'b' => self.check_keyword(1, "reak", TokenType::Break),
            b'c' => {
                if self.current - self.token_start > 1 {
                    match &lexeme.as_bytes()[1] {
                        b'l' => self.check_keyword(2, "ass", TokenType::Class),
                        b'o' => {
                            if self.current - self.token_start > 2 {
                                match &lexeme.as_bytes()[2] {
                                    b'n' => {
                                        if self.current - self.token_start > 3 {
                                            match &lexeme.as_bytes()[3] {
                                                b's' => self.check_keyword(
                                                    4,
                                                    "truct",
                                                    TokenType::Construct,
                                                ),
                                                b't' => self.check_keyword(
                                                    4,
                                                    "inue",
                                                    TokenType::Continue,
                                                ),
                                                _ => TokenType::Name,
                                            }
                                        } else {
                                            TokenType::Name
                                        }
                                    }
                                    _ => TokenType::Name,
                                }
                            } else {
                                TokenType::Name
                            }
                        }
                        _ => TokenType::Name,
                    }
                } else {
                    TokenType::Name
                }
            }
            b'e' => self.check_keyword(1, "lse", TokenType::Else),
            b'f' => {
                if self.current - self.token_start > 1 {
                    match &lexeme.as_bytes()[1] {
                        b'a' => self.check_keyword(2, "lse", TokenType::False),
                        b'o' => {
                            if self.current - self.token_start > 2 {
                                match &lexeme.as_bytes()[2] {
                                    b'r' => {
                                        if self.current - self.token_start == 3 {
                                            TokenType::For
                                        } else if self.current - self.token_start > 3
                                            && lexeme.as_bytes()[3] == b'e'
                                        {
                                            self.check_keyword(4, "ign", TokenType::Foreign)
                                        } else {
                                            TokenType::Name
                                        }
                                    }
                                    _ => TokenType::Name,
                                }
                            } else {
                                TokenType::Name
                            }
                        }
                        _ => TokenType::Name,
                    }
                } else {
                    TokenType::Name
                }
            }
            b'i' => {
                if self.current - self.token_start > 1 {
                    match &lexeme.as_bytes()[1] {
                        b'f' => self.check_keyword(2, "", TokenType::If),
                        b'm' => self.check_keyword(2, "port", TokenType::Import),
                        b'n' => self.check_keyword(2, "", TokenType::In),
                        b's' => self.check_keyword(2, "", TokenType::Is),
                        _ => TokenType::Name,
                    }
                } else {
                    TokenType::Name
                }
            }
            b'n' => self.check_keyword(1, "ull", TokenType::Null),
            b'r' => self.check_keyword(1, "eturn", TokenType::Return),
            b's' => {
                if self.current - self.token_start > 1 {
                    match &lexeme.as_bytes()[1] {
                        b't' => self.check_keyword(2, "atic", TokenType::Static),
                        b'u' => self.check_keyword(2, "per", TokenType::Super),
                        _ => TokenType::Name,
                    }
                } else {
                    TokenType::Name
                }
            }
            b't' => {
                if self.current - self.token_start > 1 {
                    match &lexeme.as_bytes()[1] {
                        b'h' => self.check_keyword(2, "is", TokenType::This),
                        b'r' => self.check_keyword(2, "ue", TokenType::True),
                        _ => TokenType::Name,
                    }
                } else {
                    TokenType::Name
                }
            }
            b'v' => self.check_keyword(1, "ar", TokenType::Var),
            b'w' => self.check_keyword(1, "hile", TokenType::While),
            _ => TokenType::Name,
        }
    }

    fn identifier(&mut self) -> Token {
        while Self::is_alnum(self.peek()) {
            self.advance_char();
        }
        let token_type = self.identifier_type();
        self.make_token(token_type)
    }

    /// Whether the next token is a dot, which stays unread.
    pub(crate) fn next_is_dot(&mut self) -> bool {
        let (current, line) = (self.current, self.line);
        self.skip_whitespace();
        let is_dot = self.peek() == '.' && self.peek_next() != '.';
        (self.current, self.line) = (current, line);
        is_dot
    }

    /// Scan the next token from source.
    pub fn scan_token(&mut self) -> Token {
        if let Some(error_token) = self.skip_whitespace() {
            return error_token;
        }
        self.token_start = self.current;

        if self.peek() == '\0' {
            return self.make_token(TokenType::Eof);
        }

        let c = self.advance_char();

        if Self::is_digit(c) {
            return self.number();
        }

        if c == '_' {
            if self.match_char('_') {
                while Self::is_alnum(self.peek()) {
                    self.advance_char();
                }
                return self.make_token(TokenType::StaticField);
            }
            while Self::is_alnum(self.peek()) {
                self.advance_char();
            }
            return self.make_token(TokenType::Field);
        }

        if Self::is_alpha(c) {
            return self.identifier();
        }

        match c {
            '(' => {
                if !self.interpolation_parens.is_empty() {
                    if let Some(count) = self.interpolation_parens.last_mut() {
                        *count += 1;
                    }
                }
                self.make_token(TokenType::LeftParen)
            }
            ')' => {
                if !self.interpolation_parens.is_empty() {
                    if let Some(count) = self.interpolation_parens.last_mut() {
                        *count -= 1;
                        if *count == 0 {
                            self.interpolation_parens.pop();
                            return self.string_token();
                        }
                    }
                }
                self.make_token(TokenType::RightParen)
            }
            '[' => self.make_token(TokenType::LeftBracket),
            ']' => self.make_token(TokenType::RightBracket),
            '{' => self.make_token(TokenType::LeftBrace),
            '}' => self.make_token(TokenType::RightBrace),
            ':' => self.make_token(TokenType::Colon),
            ',' => self.make_token(TokenType::Comma),
            '*' => self.make_token(TokenType::Star),
            '%' => self.make_token(TokenType::Percent),
            '#' => {
                // `#!key` is an attribute.
                let is_shebang = self.peek() == '!' && self.peek_next() == '/';
                if self.line == 1 && is_shebang {
                    while self.peek() != '\n' && self.peek() != '\0' {
                        self.advance_char();
                    }
                    return self.scan_token();
                }
                self.make_token(TokenType::Hash)
            }
            '^' => self.make_token(TokenType::Caret),
            '~' => self.make_token(TokenType::Tilde),
            '?' => self.make_token(TokenType::Question),
            '\n' => self.make_token(TokenType::Line),
            '.' => {
                if self.match_char('.') {
                    if self.match_char('.') {
                        self.make_token(TokenType::DotDotDot)
                    } else {
                        self.make_token(TokenType::DotDot)
                    }
                } else {
                    self.make_token(TokenType::Dot)
                }
            }
            '+' => self.make_token(TokenType::Plus),
            '-' => self.make_token(TokenType::Minus),
            '/' => self.make_token(TokenType::Slash),
            '|' => {
                if self.match_char('|') {
                    self.make_token(TokenType::PipePipe)
                } else {
                    self.make_token(TokenType::Pipe)
                }
            }
            '&' => {
                if self.match_char('&') {
                    self.make_token(TokenType::AmpAmp)
                } else {
                    self.make_token(TokenType::Amp)
                }
            }
            '!' => {
                if self.match_char('=') {
                    self.make_token(TokenType::BangEq)
                } else {
                    self.make_token(TokenType::Bang)
                }
            }
            '=' => {
                if self.match_char('=') {
                    self.make_token(TokenType::EqEq)
                } else {
                    self.make_token(TokenType::Eq)
                }
            }
            '<' => {
                if self.match_char('<') {
                    self.make_token(TokenType::LtLt)
                } else if self.match_char('=') {
                    self.make_token(TokenType::LtEq)
                } else {
                    self.make_token(TokenType::Lt)
                }
            }
            '>' => {
                if self.match_char('>') {
                    self.make_token(TokenType::GtGt)
                } else if self.match_char('=') {
                    self.make_token(TokenType::GtEq)
                } else {
                    self.make_token(TokenType::Gt)
                }
            }
            '"' => {
                if self.peek() == '"' && self.peek_next() == '"' {
                    self.raw_string()
                } else {
                    self.string_token()
                }
            }
            _ => self.error_token("Unexpected character"),
        }
    }

    /// Scan a string literal (may be interpolated).
    fn string_token(&mut self) -> Token {
        let mut string_bytes = Vec::new();

        loop {
            let c = self.peek();

            if c == '"' {
                self.advance_char();
                break;
            }

            if c == '\0' {
                return self.error_token("Unterminated string");
            }

            if c == '\r' {
                self.advance_char();
                continue;
            }

            if c == '\n' {
                self.advance_char();
                string_bytes.push(b'\n');
                continue;
            }

            // Check for interpolation: %(
            if c == '%' && self.peek_next() == '(' {
                if self.interpolation_parens.len() >= MAX_INTERPOLATION_NESTING {
                    return self.error_token("String interpolation may only nest 8 levels deep");
                }

                self.advance_char(); // consume %
                self.advance_char(); // consume (
                self.interpolation_parens.push(1);

                let string_value = Self::bytes_to_latin1(&string_bytes);

                return Token::with_string_bytes(
                    TokenType::Interpolation,
                    string_value,
                    self.line,
                    Span::new(self.token_start, self.current),
                    string_bytes,
                );
            }

            if c == '\\' {
                self.advance_char();
                let escaped = self.peek();
                self.advance_char();

                match escaped {
                    '"' => string_bytes.push(b'"'),
                    '\\' => string_bytes.push(b'\\'),
                    '0' => string_bytes.push(0),
                    'a' => string_bytes.push(0x07),
                    'b' => string_bytes.push(0x08),
                    'e' => string_bytes.push(0x1B),
                    'f' => string_bytes.push(0x0C),
                    'n' => string_bytes.push(b'\n'),
                    'r' => string_bytes.push(b'\r'),
                    't' => string_bytes.push(b'\t'),
                    'v' => string_bytes.push(0x0B),
                    '%' => string_bytes.push(b'%'),
                    'x' => match self.read_hex_escape(2, "byte") {
                        Ok(value) => string_bytes.push(value as u8),
                        Err(msg) => return self.error_token(&msg),
                    },
                    'u' => match self.read_hex_escape(4, "Unicode") {
                        Ok(value) => Self::encode_utf8_bytes(value, &mut string_bytes),
                        Err(msg) => return self.error_token(&msg),
                    },
                    'U' => match self.read_hex_escape(8, "Unicode") {
                        Ok(value) => {
                            if value > 0x10FFFF {
                                return self.error_token("Invalid Unicode code point (too large)");
                            }
                            Self::encode_utf8_bytes(value, &mut string_bytes);
                        }
                        Err(msg) => return self.error_token(&msg),
                    },
                    _ => {
                        return self.error_token(&format!("Invalid escape character '{escaped}'."));
                    }
                }
            } else {
                self.advance_char();
                string_bytes.push(c as u8);
            }
        }

        let string_value = Self::bytes_to_latin1(&string_bytes);

        Token::with_string_bytes(
            TokenType::String,
            string_value,
            self.line,
            Span::new(self.token_start, self.current),
            string_bytes,
        )
    }

    /// Scan a raw string literal (triple-quoted).
    fn raw_string(&mut self) -> Token {
        self.advance_char(); // second "
        self.advance_char(); // third "

        let mut string_value = String::new();
        let mut skip_start: i32 = 0;
        let mut first_newline: i32 = -1;
        let mut skip_end: i32 = -1;
        let mut last_newline: i32 = -1;

        loop {
            let c = self.peek();
            let c1 = self.peek_next();
            let c2 = self.peek_at(2);

            if c == '\r' {
                self.advance_char();
                continue;
            }

            if c == '\n' {
                if first_newline == -1 {
                    first_newline = string_value.len() as i32;
                }
                last_newline = string_value.len() as i32;
                skip_end = last_newline;
            }

            if c == '"' && c1 == '"' && c2 == '"' {
                break;
            }

            if c == '\0' || c1 == '\0' || c2 == '\0' {
                return self.error_token("Unterminated raw string");
            }

            let is_whitespace = c == ' ' || c == '\t';
            let skippable = skip_start != -1 && is_whitespace && first_newline == -1;
            if skippable {
                skip_start = string_value.len() as i32 + 1;
            }
            if first_newline == -1 && !is_whitespace && c != '\n' {
                skip_start = -1;
            }

            if c != '\n' && !is_whitespace {
                skip_end = -1;
            } else if c == '\n' {
                skip_end = string_value.len() as i32;
            }

            string_value.push(c);
            self.advance_char();
        }

        // Consume closing """
        self.advance_char();
        self.advance_char();
        self.advance_char();

        let mut offset: usize = 0;
        let mut count: usize = string_value.len();

        if first_newline != -1 && skip_start == first_newline {
            offset = (first_newline + 1) as usize;
        }
        if last_newline != -1 && skip_end == last_newline {
            count = last_newline as usize;
        }
        if offset > count {
            count = 0;
        } else {
            count -= offset;
        }

        let result = if offset < string_value.len() && count > 0 {
            string_value[offset..offset + count].to_string()
        } else if count == 0 {
            String::new()
        } else {
            string_value
        };

        let bytes = result.as_bytes().to_vec();

        Token::with_string_bytes(
            TokenType::String,
            result,
            self.line,
            Span::new(self.token_start, self.current),
            bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_tokens() {
        let mut lexer = Lexer::new("var x = 42");
        let t1 = lexer.scan_token();
        assert_eq!(t1.token_type, TokenType::Var);
        let t2 = lexer.scan_token();
        assert_eq!(t2.token_type, TokenType::Name);
        assert_eq!(t2.lexeme, "x");
        let t3 = lexer.scan_token();
        assert_eq!(t3.token_type, TokenType::Eq);
        let t4 = lexer.scan_token();
        assert_eq!(t4.token_type, TokenType::Number);
        assert_eq!(t4.number_value, Some(42.0));
    }

    #[test]
    fn test_string_token() {
        let mut lexer = Lexer::new("\"hello\"");
        let t = lexer.scan_token();
        assert_eq!(t.token_type, TokenType::String);
        assert_eq!(t.string_bytes, Some(b"hello".to_vec()));
    }

    #[test]
    fn test_spans() {
        let mut lexer = Lexer::new("var x");
        let t1 = lexer.scan_token();
        assert_eq!(t1.span, Span::new(0, 3));
        let t2 = lexer.scan_token();
        assert_eq!(t2.span, Span::new(4, 5));
    }

    #[test]
    fn test_interpolation() {
        let mut lexer = Lexer::new("\"hi %(name)!\"");
        let t1 = lexer.scan_token();
        assert_eq!(t1.token_type, TokenType::Interpolation);
        assert_eq!(t1.string_bytes, Some(b"hi ".to_vec()));

        let t2 = lexer.scan_token();
        assert_eq!(t2.token_type, TokenType::Name);
        assert_eq!(t2.lexeme, "name");

        // The closing ) triggers string continuation (not a RightParen)
        let t3 = lexer.scan_token();
        assert_eq!(t3.token_type, TokenType::String);
        assert_eq!(t3.string_bytes, Some(b"!".to_vec()));

        let t4 = lexer.scan_token();
        assert_eq!(t4.token_type, TokenType::Eof);
    }
}
