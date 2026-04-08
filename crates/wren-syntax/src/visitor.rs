//! Visitor trait for traversing the Wren AST.
//!
//! Provides `.walk_*()` default methods that recurse into children,
//! so implementors only need to override the nodes they care about.

use crate::ast::*;

/// Trait for visiting AST nodes.
///
/// Every `visit_*` method has a default implementation that calls the
/// corresponding `walk_*` function, recursing into child nodes.
/// Override specific `visit_*` methods to customise behaviour.
pub trait SyntaxVisitor {
    // ---- Module ----

    fn visit_module(&mut self, module: &Module) {
        walk_module(self, module);
    }

    // ---- Definitions ----

    fn visit_definition(&mut self, def: &Definition) {
        walk_definition(self, def);
    }

    // ---- Statements ----

    fn visit_stmt(&mut self, stmt: &Stmt) {
        walk_stmt(self, stmt);
    }

    // ---- Expressions ----

    fn visit_expr(&mut self, expr: &Expr) {
        walk_expr(self, expr);
    }

    // ---- Class ----

    fn visit_class(&mut self, class: &ClassDecl) {
        walk_class(self, class);
    }

    fn visit_method(&mut self, method: &MethodDef) {
        walk_method(self, method);
    }

    // ---- Import ----

    fn visit_import(&mut self, import: &ImportStmt) {
        let _ = import;
    }

    // ---- Var ----

    fn visit_var_decl(&mut self, var: &VarDecl) {
        walk_var_decl(self, var);
    }

    // ---- Attribute ----

    fn visit_attribute(&mut self, attr: &Attribute) {
        let _ = attr;
    }
}

// ---- Walk functions ----

pub fn walk_module<V: SyntaxVisitor + ?Sized>(visitor: &mut V, module: &Module) {
    for def in &module.definitions {
        visitor.visit_definition(def);
    }
}

pub fn walk_definition<V: SyntaxVisitor + ?Sized>(visitor: &mut V, def: &Definition) {
    for attr in &def.attributes {
        visitor.visit_attribute(attr);
    }
    match &def.kind {
        DefinitionKind::Class(class) => visitor.visit_class(class),
        DefinitionKind::Variable(var) => visitor.visit_var_decl(var),
        DefinitionKind::Import(import) => visitor.visit_import(import),
        DefinitionKind::Statement(stmt) => visitor.visit_stmt(stmt),
    }
}

pub fn walk_stmt<V: SyntaxVisitor + ?Sized>(visitor: &mut V, stmt: &Stmt) {
    match &stmt.kind {
        StmtKind::Expression(expr) => visitor.visit_expr(expr),
        StmtKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            visitor.visit_expr(condition);
            visitor.visit_stmt(then_branch);
            if let Some(alt) = else_branch {
                visitor.visit_stmt(alt);
            }
        }
        StmtKind::While { condition, body } => {
            visitor.visit_expr(condition);
            visitor.visit_stmt(body);
        }
        StmtKind::For { sequence, body, .. } => {
            visitor.visit_expr(sequence);
            visitor.visit_stmt(body);
        }
        StmtKind::Return(Some(value)) => visitor.visit_expr(value),
        StmtKind::Return(None) => {}
        StmtKind::Break => {}
        StmtKind::Continue => {}
        StmtKind::Block(defs) => {
            for def in defs {
                visitor.visit_definition(def);
            }
        }
        StmtKind::VarDecl(var) => visitor.visit_var_decl(var),
    }
}

pub fn walk_expr<V: SyntaxVisitor + ?Sized>(visitor: &mut V, expr: &Expr) {
    match &expr.kind {
        ExprKind::Number(_)
        | ExprKind::Bool(_)
        | ExprKind::Null
        | ExprKind::Variable(_)
        | ExprKind::Field(_)
        | ExprKind::StaticField(_)
        | ExprKind::This => {}

        ExprKind::String(_) => {}

        ExprKind::Interpolation(parts) => {
            for part in parts {
                if let InterpolationPart::Expr(e) = part {
                    visitor.visit_expr(e);
                }
            }
        }

        ExprKind::Super(sup) => match sup {
            SuperExpr::Named { args, .. } => {
                if let Some(args) = args {
                    for arg in args {
                        visitor.visit_expr(arg);
                    }
                }
            }
            SuperExpr::Unnamed { args } => {
                for arg in args {
                    visitor.visit_expr(arg);
                }
            }
            SuperExpr::Bare => {}
        },

        ExprKind::Grouping(inner) => visitor.visit_expr(inner),

        ExprKind::List(elements) => {
            for element in elements {
                visitor.visit_expr(element);
            }
        }

        ExprKind::Map(entries) => {
            for entry in entries {
                visitor.visit_expr(&entry.key);
                visitor.visit_expr(&entry.value);
            }
        }

        ExprKind::Unary { operand, .. } => visitor.visit_expr(operand),

        ExprKind::Binary { left, right, .. } => {
            visitor.visit_expr(left);
            visitor.visit_expr(right);
        }

        ExprKind::LogicalAnd { left, right } | ExprKind::LogicalOr { left, right } => {
            visitor.visit_expr(left);
            visitor.visit_expr(right);
        }

        ExprKind::Is {
            value, type_expr, ..
        } => {
            visitor.visit_expr(value);
            visitor.visit_expr(type_expr);
        }

        ExprKind::Conditional {
            condition,
            then_expr,
            else_expr,
        } => {
            visitor.visit_expr(condition);
            visitor.visit_expr(then_expr);
            visitor.visit_expr(else_expr);
        }

        ExprKind::DotCall {
            receiver,
            args,
            block_arg,
            ..
        } => {
            visitor.visit_expr(receiver);
            if let Some(args) = args {
                for arg in args {
                    visitor.visit_expr(arg);
                }
            }
            if let Some(block) = block_arg {
                visitor.visit_expr(block);
            }
        }

        ExprKind::Subscript { receiver, args } => {
            visitor.visit_expr(receiver);
            for arg in args {
                visitor.visit_expr(arg);
            }
        }

        ExprKind::SubscriptAssign {
            receiver,
            args,
            value,
        } => {
            visitor.visit_expr(receiver);
            for arg in args {
                visitor.visit_expr(arg);
            }
            visitor.visit_expr(value);
        }

        ExprKind::Assign { value, .. } => {
            visitor.visit_expr(value);
        }

        ExprKind::SetterCall {
            receiver, value, ..
        } => {
            visitor.visit_expr(receiver);
            visitor.visit_expr(value);
        }

        ExprKind::BlockArg(block) => {
            walk_block_body(visitor, &block.body);
        }

        ExprKind::ImplicitThisCall {
            args, block_arg, ..
        } => {
            if let Some(args) = args {
                for arg in args {
                    visitor.visit_expr(arg);
                }
            }
            if let Some(block) = block_arg {
                visitor.visit_expr(block);
            }
        }

        ExprKind::ImplicitThisSetter { value, .. } => {
            visitor.visit_expr(value);
        }

        ExprKind::Call { callee, args } => {
            visitor.visit_expr(callee);
            for arg in args {
                visitor.visit_expr(arg);
            }
        }
    }
}

pub fn walk_class<V: SyntaxVisitor + ?Sized>(visitor: &mut V, class: &ClassDecl) {
    if let Some(superclass) = &class.superclass {
        visitor.visit_expr(superclass);
    }
    for method in &class.methods {
        visitor.visit_method(method);
    }
}

pub fn walk_method<V: SyntaxVisitor + ?Sized>(visitor: &mut V, method: &MethodDef) {
    for attr in &method.attributes {
        visitor.visit_attribute(attr);
    }
    if let Some(body) = &method.body {
        match body {
            MethodBody::Block(defs) => {
                for def in defs {
                    visitor.visit_definition(def);
                }
            }
            MethodBody::Expression(expr) => {
                visitor.visit_expr(expr);
            }
        }
    }
}

pub fn walk_var_decl<V: SyntaxVisitor + ?Sized>(visitor: &mut V, var: &VarDecl) {
    if let Some(init) = &var.initializer {
        visitor.visit_expr(init);
    }
}

fn walk_block_body<V: SyntaxVisitor + ?Sized>(visitor: &mut V, body: &BlockBody) {
    match body {
        BlockBody::Expression(expr) => visitor.visit_expr(expr),
        BlockBody::Statements(defs) => {
            for def in defs {
                visitor.visit_definition(def);
            }
        }
    }
}
