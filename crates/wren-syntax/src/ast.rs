//! AST (Abstract Syntax Tree) node types for Wren.
//!
//! The AST is designed to faithfully represent all Wren syntax constructs
//! with full span information for IDE/analysis use. Every node carries a
//! [`Span`] indicating its byte range in the source.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};

use crate::span::Span;

// ---- Chains ----

/// A boxed node that can be part of a long chain of nodes, such as the left operand
/// of `a + b + c`, or what follows an `else` in `else if`.
///
/// Dropping it does not recurse along the chain.
#[derive(Debug, Clone)]
pub struct Link<T: Chained>(Box<T>);

/// A node with a [`Link`] to another one.
pub trait Chained: Sized {
    /// The next node of the chain.
    fn next_link(&mut self) -> Option<&mut Link<Self>>;
    /// A node without a link, to leave behind when taking one out of the tree.
    fn placeholder() -> Self;
}

impl<T: Chained> From<T> for Link<T> {
    fn from(node: T) -> Self {
        Self(Box::new(node))
    }
}

impl<T: Chained> Deref for Link<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Chained> DerefMut for Link<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: Chained> Drop for Link<T> {
    fn drop(&mut self) {
        if self.next_link().is_some() {
            drop_chain(self);
        }
    }
}

/// This has its own stack frame, so that nodes without a chain don't need it.
#[inline(never)]
fn drop_chain<T: Chained>(link: &mut Link<T>) {
    let mut node = core::mem::replace(&mut **link, T::placeholder());
    while let Some(next) = node.next_link() {
        // The rest of the node is dropped here, without the next one.
        node = core::mem::replace(&mut **next, T::placeholder());
    }
}

// ---- Top-level ----

/// A parsed Wren module (one source file).
#[derive(Debug, Clone)]
pub struct Module {
    pub definitions: Vec<Definition>,
    pub span: Span,
}

/// A top-level definition in a module.
#[derive(Debug, Clone)]
pub struct Definition {
    pub attributes: Vec<Attribute>,
    pub kind: DefinitionKind,
    pub span: Span,
}

/// The kind of top-level definition.
#[derive(Debug, Clone)]
pub enum DefinitionKind {
    Class(ClassDecl),
    Variable(VarDecl),
    Import(ImportStmt),
    Statement(Stmt),
}

// ---- Statements ----

/// A statement.
#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

impl Chained for Stmt {
    fn next_link(&mut self) -> Option<&mut Link<Self>> {
        match &mut self.kind {
            StmtKind::If { else_branch, .. } => else_branch.as_mut(),
            _ => None,
        }
    }

    fn placeholder() -> Self {
        Self {
            kind: StmtKind::Break,
            span: Span::point(0),
        }
    }
}

/// The kind of statement.
#[derive(Debug, Clone)]
pub enum StmtKind {
    /// An expression used as a statement (result is discarded).
    Expression(Expr),
    /// `if (cond) then` or `if (cond) then else alt`
    If {
        condition: Expr,
        then_branch: Box<Stmt>,
        else_branch: Option<Link<Stmt>>,
    },
    /// `while (cond) body`
    While { condition: Expr, body: Box<Stmt> },
    /// `for (variable in sequence) body`
    For {
        variable: String,
        variable_span: Span,
        sequence: Expr,
        body: Box<Stmt>,
    },
    /// `return` or `return expr`
    Return(Option<Expr>),
    /// `break`
    Break,
    /// `continue`
    Continue,
    /// `{ stmts }`
    Block(Vec<Definition>),
    /// `var name = expr` (local)
    VarDecl(VarDecl),
}

// ---- Variable declaration ----

/// `var name` or `var name = initializer`
#[derive(Debug, Clone)]
pub struct VarDecl {
    pub name: String,
    pub name_span: Span,
    pub initializer: Option<Expr>,
    pub span: Span,
}

// ---- Import ----

/// `import "module"` or `import "module" for Var1, Var2 as Alias`
#[derive(Debug, Clone)]
pub struct ImportStmt {
    pub module_name: String,
    pub module_span: Span,
    pub variables: Vec<ImportVariable>,
    pub span: Span,
}

/// A single imported variable, optionally aliased.
#[derive(Debug, Clone)]
pub struct ImportVariable {
    pub name: String,
    pub name_span: Span,
    pub alias: Option<String>,
    pub alias_span: Option<Span>,
    pub span: Span,
}

// ---- Classes ----

/// A class declaration.
#[derive(Debug, Clone)]
pub struct ClassDecl {
    pub name: String,
    pub name_span: Span,
    pub is_foreign: bool,
    pub superclass: Option<Expr>,
    pub methods: Vec<MethodDef>,
    pub span: Span,
}

/// A method definition within a class.
#[derive(Debug, Clone)]
pub struct MethodDef {
    pub attributes: Vec<Attribute>,
    pub is_static: bool,
    pub is_foreign: bool,
    pub is_constructor: bool,
    pub signature: MethodSignature,
    pub body: Option<MethodBody>,
    pub span: Span,
}

/// The body of a method — either a block of statements or a single expression.
#[derive(Debug, Clone)]
pub enum MethodBody {
    /// `{ stmts }` — statement list body
    Block(Vec<Definition>),
    /// `{ expr }` — single expression body
    Expression(Expr),
}

/// A method signature.
#[derive(Debug, Clone)]
pub struct MethodSignature {
    pub kind: SignatureKind,
    pub span: Span,
}

/// Kind of method signature.
#[derive(Debug, Clone)]
pub enum SignatureKind {
    /// A getter: `name`
    Getter(String),
    /// A method: `name(params)` (includes 0-arg methods with parens)
    Method { name: String, params: Vec<Param> },
    /// A setter: `name=(value)`
    Setter { name: String, param: Param },
    /// Subscript getter: `[params]`
    Subscript { params: Vec<Param> },
    /// Subscript setter: `[params]=(value)`
    SubscriptSetter {
        params: Vec<Param>,
        value_param: Param,
    },
    /// Constructor: `construct name(params)`
    Initializer { name: String, params: Vec<Param> },
}

/// A parameter in a method signature.
#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub span: Span,
}

// ---- Attributes ----

/// An attribute: `#key`, `#key = value`, `#!key`, `#group(key = value, ...)`
#[derive(Debug, Clone)]
pub struct Attribute {
    pub is_runtime: bool,
    pub kind: AttributeKind,
    pub span: Span,
}

/// Kind of attribute.
#[derive(Debug, Clone)]
pub enum AttributeKind {
    /// `#key` or `#key = value`
    Simple {
        key: String,
        value: Option<AttributeValue>,
    },
    /// `#group(key = value, key2 = value2)`
    Group {
        group: String,
        entries: Vec<AttributeEntry>,
    },
}

/// An entry in a grouped attribute: `key = value`
#[derive(Debug, Clone)]
pub struct AttributeEntry {
    pub key: String,
    pub key_span: Span,
    pub value: Option<AttributeValue>,
    pub span: Span,
}

/// A literal value in an attribute.
#[derive(Debug, Clone)]
pub enum AttributeValue {
    Bool(bool),
    Number(f64),
    String(String),
    Name(String),
}

// ---- Expressions ----

/// An expression.
#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    /// The operand on the left of an operator, or what is called, accessed or
    /// subscripted.
    ///
    /// Operators in a row nest here without a limit on their number, if the parser
    /// was told [not to count them](crate::parser::Limits::count_chains). Code that
    /// recurses over the tree should then follow this in a loop.
    pub fn left_operand(&self) -> Option<&Expr> {
        match &self.kind {
            ExprKind::Binary { left, .. }
            | ExprKind::LogicalAnd { left, .. }
            | ExprKind::LogicalOr { left, .. }
            | ExprKind::Is { value: left, .. }
            | ExprKind::Conditional {
                condition: left, ..
            }
            | ExprKind::DotCall { receiver: left, .. }
            | ExprKind::Subscript { receiver: left, .. }
            | ExprKind::SubscriptAssign { receiver: left, .. }
            | ExprKind::SetterCall { receiver: left, .. }
            | ExprKind::Call { callee: left, .. } => Some(left),
            _ => None,
        }
    }
}

impl Chained for Expr {
    fn next_link(&mut self) -> Option<&mut Link<Self>> {
        match &mut self.kind {
            ExprKind::Binary { left, .. }
            | ExprKind::LogicalAnd { left, .. }
            | ExprKind::LogicalOr { left, .. }
            | ExprKind::Is { value: left, .. }
            | ExprKind::Conditional {
                condition: left, ..
            }
            | ExprKind::DotCall { receiver: left, .. }
            | ExprKind::Subscript { receiver: left, .. }
            | ExprKind::SubscriptAssign { receiver: left, .. }
            | ExprKind::SetterCall { receiver: left, .. }
            | ExprKind::Call { callee: left, .. } => Some(left),
            _ => None,
        }
    }

    fn placeholder() -> Self {
        Self {
            kind: ExprKind::Null,
            span: Span::point(0),
        }
    }
}

/// The kind of expression.
#[derive(Debug, Clone)]
pub enum ExprKind {
    /// A numeric literal.
    Number(f64),
    /// A string literal (decoded bytes).
    String(Vec<u8>),
    /// String interpolation: parts alternate between string segments and expressions.
    /// e.g. `"hello %(name)!"` → `[StringPart("hello "), Expr(name), StringPart("!")]`
    Interpolation(Vec<InterpolationPart>),
    /// `true`
    Bool(bool),
    /// `null`
    Null,
    /// A variable reference: identifier.
    Variable(String),
    /// An instance field reference: `_fieldName`.
    Field(String),
    /// A static field reference: `__staticFieldName`.
    StaticField(String),
    /// `this`
    This,
    /// `super.method(args)` or `super(args)` or bare `super`
    Super(SuperExpr),
    /// Parenthesized expression: `(expr)`
    Grouping(Box<Expr>),
    /// List literal: `[a, b, c]`
    List(Vec<Expr>),
    /// Map literal: `{key: value, ...}`
    Map(Vec<MapEntry>),
    /// Unary operation: `-expr`, `!expr`, `~expr`
    Unary {
        op: UnaryOp,
        op_span: Span,
        operand: Box<Expr>,
    },
    /// Binary operation: `a + b`, `a == b`, etc.
    Binary {
        left: Link<Expr>,
        op: BinaryOp,
        op_span: Span,
        right: Box<Expr>,
    },
    /// Logical AND: `a && b` (short-circuit)
    LogicalAnd { left: Link<Expr>, right: Box<Expr> },
    /// Logical OR: `a || b` (short-circuit)
    LogicalOr { left: Link<Expr>, right: Box<Expr> },
    /// Type check: `value is Type`
    Is {
        value: Link<Expr>,
        type_expr: Box<Expr>,
    },
    /// Ternary conditional: `cond ? then : else`
    Conditional {
        condition: Link<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    /// Method call on a receiver: `obj.method(args)` or `obj.prop`
    DotCall {
        receiver: Link<Expr>,
        method: String,
        method_span: Span,
        args: Option<Vec<Expr>>,
        block_arg: Option<Box<Expr>>,
    },
    /// Subscript: `obj[args]`
    Subscript {
        receiver: Link<Expr>,
        args: Vec<Expr>,
    },
    /// Subscript assignment: `obj[args] = value`
    SubscriptAssign {
        receiver: Link<Expr>,
        args: Vec<Expr>,
        value: Box<Expr>,
    },
    /// Assignment: `name = value` or `_field = value` or `__field = value`
    Assign {
        target: AssignTarget,
        target_span: Span,
        value: Box<Expr>,
    },
    /// Setter call: `obj.prop = value`
    SetterCall {
        receiver: Link<Expr>,
        name: String,
        name_span: Span,
        value: Box<Expr>,
    },
    /// Block argument / closure: `{ |params| body }` or `Fn.new { body }`
    BlockArg(BlockExpr),
    /// Implicit `this` method call: `methodName(args)` inside a class
    ImplicitThisCall {
        method: String,
        method_span: Span,
        args: Option<Vec<Expr>>,
        block_arg: Option<Box<Expr>>,
    },
    /// Implicit `this` setter: `name = value` inside a class
    ImplicitThisSetter {
        name: String,
        name_span: Span,
        value: Box<Expr>,
    },
    /// A bare function call: `name(args)` — only for `call()` on stack values
    Call { callee: Link<Expr>, args: Vec<Expr> },
}

/// A part of string interpolation.
#[derive(Debug, Clone)]
pub enum InterpolationPart {
    /// A literal string segment.
    String(Vec<u8>),
    /// An interpolated expression.
    Expr(Expr),
}

/// A key-value entry in a map literal.
#[derive(Debug, Clone)]
pub struct MapEntry {
    pub key: Expr,
    pub value: Expr,
    pub span: Span,
}

/// A call to a method of the superclass.
#[derive(Debug, Clone)]
pub struct SuperExpr {
    /// The method and where it is named, as in `super.method`. Without it, the
    /// call is to the method with the same name as the enclosing one.
    pub method: Option<(String, Span)>,
    /// The argument list. `None` if there are no parentheses.
    pub args: Option<Vec<Expr>>,
    /// Block argument, as in `super.method { ... }`.
    pub block_arg: Option<Box<Expr>>,
    /// The value being assigned, as in `super.name = value`.
    pub value: Option<Box<Expr>>,
}

impl SuperExpr {
    /// The expressions in this call, in evaluation order.
    pub fn children(&self) -> impl Iterator<Item = &Expr> {
        self.args
            .iter()
            .flatten()
            .chain(self.block_arg.as_deref())
            .chain(self.value.as_deref())
    }
}

/// A block/closure expression.
#[derive(Debug, Clone)]
pub struct BlockExpr {
    pub params: Vec<Param>,
    pub body: BlockBody,
    pub span: Span,
}

/// The body of a block expression.
#[derive(Debug, Clone)]
pub enum BlockBody {
    /// `{ expr }` — single expression
    Expression(Box<Expr>),
    /// `{ stmts }` — statement list  
    Statements(Vec<Definition>),
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// `-`
    Negate,
    /// `!`
    Not,
    /// `~`
    BitwiseNot,
}

/// A binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Equal,
    NotEqual,
    LessThan,
    LessEqual,
    GreaterThan,
    GreaterEqual,
    BitwiseAnd,
    BitwiseOr,
    BitwiseXor,
    LeftShift,
    RightShift,
    Range,
    RangeInclusive,
}

/// An assignment target.
#[derive(Debug, Clone)]
pub enum AssignTarget {
    /// A simple variable: `name`
    Variable(String),
    /// An instance field: `_field`
    Field(String),
    /// A static field: `__field`
    StaticField(String),
    /// A module-level variable: `ModuleName`
    ModuleVariable(String),
}

// ---- Diagnostics ----

/// Severity of a diagnostic message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

/// A secondary label attached to a diagnostic, pointing to a related source location.
#[derive(Debug, Clone)]
pub struct Label {
    /// The span this label points to.
    pub span: Span,
    /// Explanatory message for this label (e.g. "previous definition here").
    pub message: String,
}

impl Label {
    /// Create a new label.
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// A machine-applicable fix suggestion.
#[derive(Debug, Clone)]
pub struct Suggestion {
    /// The span of source text to be replaced.
    pub span: Span,
    /// The replacement text.
    pub replacement: String,
    /// Human-readable description of the fix.
    pub message: String,
}

impl Suggestion {
    /// Create a new suggestion.
    pub fn new(span: Span, replacement: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            span,
            replacement: replacement.into(),
            message: message.into(),
        }
    }
}

/// A diagnostic message (error/warning) with position information.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    /// The primary error/warning message.
    pub message: String,
    /// The primary source span this diagnostic points to.
    pub span: Span,
    /// Severity level.
    pub severity: Severity,
    /// Secondary labels providing additional context (e.g. "defined here").
    pub labels: Vec<Label>,
    /// Optional help text (e.g. "did you mean X?").
    pub help: Option<String>,
    /// Optional machine-applicable fix suggestion.
    pub suggestion: Option<Suggestion>,
}

impl Diagnostic {
    /// Create a simple diagnostic with no labels, help, or suggestions.
    pub fn simple(message: impl Into<String>, span: Span, severity: Severity) -> Self {
        Self {
            message: message.into(),
            span,
            severity,
            labels: Vec::new(),
            help: None,
            suggestion: None,
        }
    }

    /// Create an error diagnostic.
    pub fn error(message: impl Into<String>, span: Span) -> Self {
        Self::simple(message, span, Severity::Error)
    }

    /// Create a warning diagnostic.
    pub fn warning(message: impl Into<String>, span: Span) -> Self {
        Self::simple(message, span, Severity::Warning)
    }

    /// Add a secondary label.
    pub fn with_label(mut self, label: Label) -> Self {
        self.labels.push(label);
        self
    }

    /// Add help text.
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Add a fix suggestion.
    pub fn with_suggestion(mut self, suggestion: Suggestion) -> Self {
        self.suggestion = Some(suggestion);
        self
    }
}

impl core::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
            Severity::Hint => "hint",
        };
        write!(
            f,
            "[{}:{}] {}: {}",
            self.span.start, self.span.end, severity, self.message
        )
    }
}

// ---- Signature helper ----

/// Method signature type (used by both AST and lexer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureType {
    Method,
    Getter,
    Setter,
    Subscript,
    SubscriptSetter,
    Initializer,
}

/// A method signature that uniquely identifies a method.
#[derive(Debug, Clone)]
pub struct Signature {
    pub name: String,
    pub sig_type: SignatureType,
    pub arity: usize,
}

impl Signature {
    pub fn new(name: String, sig_type: SignatureType, arity: usize) -> Self {
        Self {
            name,
            sig_type,
            arity,
        }
    }

    /// Format the signature as a Wren method identifier string.
    pub fn to_method_string(&self) -> String {
        let mut result = String::new();
        match self.sig_type {
            SignatureType::Getter => {
                result.push_str(&self.name);
            }
            SignatureType::Method => {
                result.push_str(&self.name);
                result.push('(');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(')');
            }
            SignatureType::Setter => {
                result.push_str(&self.name);
                result.push_str("=(_)");
            }
            SignatureType::Subscript => {
                result.push_str(&self.name);
                result.push('[');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(']');
            }
            SignatureType::SubscriptSetter => {
                result.push_str(&self.name);
                result.push('[');
                for i in 0..(self.arity - 1) {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push_str("]=(_)");
            }
            SignatureType::Initializer => {
                result.push_str("init ");
                result.push_str(&self.name);
                result.push('(');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(')');
            }
        }
        result
    }
}
