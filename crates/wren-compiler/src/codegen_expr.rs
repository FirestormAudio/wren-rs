//! Expression compilation
//!
//! This module handles AST → bytecode codegen for all expression forms:
//! variables, fields, static fields, literals, operators, method calls,
//! subscripts, super calls, blocks/closures, string interpolation, etc.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;
use wren_syntax::ast::*;
use wren_syntax::span::Span;

use crate::value::Value;
use crate::Instruction;

use super::code::Jump;
use super::types::MethodSignature;
use super::types::*;
use super::Compiler;

impl Compiler<'_> {
    // ─── Expressions ──────────────────────────────────────────────────

    /// Compiles left operands in a loop, as there can be many operators in a row.
    pub(crate) fn compile_expr_ast(&mut self, expr: &Expr) {
        let mut operators = Vec::new();
        let mut first = expr;
        while let Some(left) = first.left_operand() {
            operators.push(first);
            first = left;
        }
        self.compile_first_operand(first);

        let mut jumps = Vec::new();
        while let Some(expr) = operators.pop() {
            self.compile_operator(expr, operators.last().copied(), &mut jumps);
        }
    }

    /// Compile an expression whose left operand is already on the stack.
    ///
    /// In `a && b && c`, both `a` and `b` can skip everything after them. `jumps`
    /// are those, and `next` is the operator that the result is for.
    #[inline(never)]
    fn compile_operator(&mut self, expr: &Expr, next: Option<&Expr>, jumps: &mut Vec<Jump>) {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Binary { op, right, .. } => {
                self.compile_expr_ast(right);
                self.emit_call_ast(1, binary_op_method(*op), false, span);
            }
            ExprKind::LogicalAnd { left, right } | ExprKind::LogicalOr { left, right } => {
                let is_and = matches!(expr.kind, ExprKind::LogicalAnd { .. });
                let jump = if is_and {
                    Instruction::And(0)
                } else {
                    Instruction::Or(0)
                };
                jumps.push(self.emit_jump(jump, left.span));
                self.compile_expr_ast(right);
                let continues = match next.map(|next| &next.kind) {
                    Some(ExprKind::LogicalAnd { .. }) => is_and,
                    Some(ExprKind::LogicalOr { .. }) => !is_and,
                    _ => false,
                };
                if !continues {
                    for jump in jumps.drain(..).rev() {
                        self.patch_jump(jump, right.span);
                    }
                }
            }
            ExprKind::Is { type_expr, .. } => {
                self.compile_expr_ast(type_expr);
                self.emit_call_ast(1, "is", false, span);
            }
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } => {
                let if_jump = self.emit_jump(Instruction::JumpIf(0), condition.span);
                self.compile_expr_ast(then_expr);
                let else_jump = self.emit_jump(Instruction::Jump(0), then_expr.span);
                self.patch_jump(if_jump, then_expr.span);
                self.compile_expr_ast(else_expr);
                self.patch_jump(else_jump, else_expr.span);
            }
            ExprKind::DotCall {
                method,
                args,
                block_arg,
                ..
            } => {
                let is_getter = args.is_none() && block_arg.is_none();
                let arg_count = self.compile_arguments_ast(args, block_arg);
                self.emit_call_ast(arg_count, method, is_getter, span);
            }
            ExprKind::Subscript { args, .. } => self.compile_subscript_ast(args, span),
            ExprKind::SubscriptAssign { args, value, .. } => {
                self.compile_subscript_assign_ast(args, value, span);
            }
            ExprKind::SetterCall { name, value, .. } => {
                self.compile_expr_ast(value);
                self.emit_call_ast(1, &format!("{name}="), false, span);
            }
            ExprKind::Call { args, .. } => {
                // call() syntax — shouldn't normally appear from parser
                for arg in args {
                    self.compile_expr_ast(arg);
                }
                let sig = build_call_signature(args.len());
                self.current_span = span;
                self.call_method(args.len(), &sig);
            }
            _ => unreachable!("no left operand"),
        }
    }

    /// Compile an expression that has no left operand.
    #[inline(never)]
    fn compile_first_operand(&mut self, expr: &Expr) {
        let span = expr.span;

        match &expr.kind {
            ExprKind::Number(n) => {
                let idx = self.make_constant(Value::Number(*n));
                self.emit_at(Instruction::Constant(idx), span);
            }
            ExprKind::String(bytes) => {
                let string_value = self.vm.new_string_from_bytes(bytes.clone());
                let idx = self.make_constant(string_value);
                self.emit_at(Instruction::Constant(idx), span);
            }
            ExprKind::Interpolation(parts) => {
                self.compile_interpolation_ast(parts, span);
            }
            ExprKind::Bool(true) => {
                self.emit_at(Instruction::True, span);
            }
            ExprKind::Bool(false) => {
                self.emit_at(Instruction::False, span);
            }
            ExprKind::Null => {
                self.emit_at(Instruction::Null, span);
            }
            ExprKind::Variable(name) => {
                self.compile_variable_load_ast(name, span);
            }
            ExprKind::Field(name) => {
                self.compile_field_load_ast(name, span);
            }
            ExprKind::StaticField(name) => {
                self.compile_static_field_load_ast(name, span);
            }
            ExprKind::This => {
                if !self.is_in_class() {
                    self.error_at_span(span, "Cannot use 'this' outside of a class method");
                    return;
                }
                let variable = self.resolve_nonmodule("this");
                self.emit_variable_load(variable, span);
            }
            ExprKind::Super(super_expr) => {
                self.compile_super_ast(super_expr, span);
            }
            ExprKind::Grouping(inner) => {
                self.compile_expr_ast(inner);
            }
            ExprKind::List(elements) => {
                self.compile_list_ast(elements, span);
            }
            ExprKind::Map(entries) => {
                self.compile_map_ast(entries, span);
            }
            ExprKind::Unary { op, operand, .. } => {
                self.compile_expr_ast(operand);
                let method_name = match op {
                    UnaryOp::Negate => "-",
                    UnaryOp::Not => "!",
                    UnaryOp::BitwiseNot => "~",
                };
                self.emit_call_ast(0, method_name, true, span);
            }
            ExprKind::Assign { target, value, .. } => {
                self.compile_assign_ast(target, value, span);
            }
            ExprKind::BlockArg(block) => {
                self.compile_block_ast(block, span);
            }
            ExprKind::ImplicitThisCall {
                method,
                method_span,
                args,
                block_arg,
            } => {
                // The parser produces ImplicitThisCall inside classes for lowercase
                // names, but the name might actually be a local/upvalue.
                // If it's a getter (no args, no block) and resolves locally, load as variable.
                let is_getter = args.is_none() && block_arg.is_none();
                if is_getter {
                    let resolved = self.resolve_nonmodule(method);
                    match resolved {
                        Variable::Local(_) | Variable::Upvalue(_) => {
                            self.emit_variable_load(resolved, span);
                            return;
                        }
                        Variable::Module => {
                            // True implicit this getter
                        }
                    }
                }
                // Load this
                let variable = self.resolve_nonmodule("this");
                self.emit_variable_load(variable, *method_span);
                let arg_count = self.compile_arguments_ast(args, block_arg);
                self.emit_call_ast(arg_count, method, is_getter, span);
            }
            ExprKind::ImplicitThisSetter {
                name,
                name_span,
                value,
            } => {
                // The parser produces ImplicitThisSetter for `name = value` inside
                // classes, but `name` might be a local/upvalue. Check first.
                let resolved = self.resolve_nonmodule(name);
                match resolved {
                    Variable::Local(index) => {
                        self.compile_expr_ast(value);
                        let slot = index.to_stack_slot(self.in_function);
                        self.emit_at(Instruction::StoreLocal(slot.as_u8()), span);
                    }
                    Variable::Upvalue(index) => {
                        self.compile_expr_ast(value);
                        self.emit_at(Instruction::StoreUpvalue(index), span);
                    }
                    Variable::Module => {
                        // True implicit this setter: this.name = value
                        let this_var = self.resolve_nonmodule("this");
                        self.emit_variable_load(this_var, *name_span);
                        self.compile_expr_ast(value);
                        let setter_name = format!("{name}=");
                        self.emit_call_ast(1, &setter_name, false, span);
                    }
                }
            }
            _ => unreachable!("has a left operand"),
        }
    }

    // ─── Variable load / store helpers ────────────────────────────────

    /// Emit load for a resolved variable.
    fn emit_variable_load(&mut self, variable: Variable, span: Span) {
        match variable {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_at(Instruction::LoadLocal(slot.as_u8()), span);
            }
            Variable::Upvalue(index) => {
                self.emit_at(Instruction::LoadUpvalue(index), span);
            }
            Variable::Module => {
                // Should not be called for Module — handle separately
            }
        }
    }

    /// Compile a variable reference by name.
    ///
    /// Mirrors the existing compiler's `variable()` method logic:
    /// 1. Try local/upvalue
    /// 2. If inside a class and not found → implicit this.getter
    /// 3. Otherwise → module variable
    #[inline(never)]
    fn compile_variable_load_ast(&mut self, name: &str, span: Span) {
        let variable = self.resolve_nonmodule(name);
        match variable {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_at(Instruction::LoadLocal(slot.as_u8()), span);
            }
            Variable::Upvalue(index) => {
                self.emit_at(Instruction::LoadUpvalue(index), span);
            }
            Variable::Module => {
                // If we're inside a method and the name starts with lowercase,
                // treat it as an implicit getter call on 'this' (receiver-less call).
                let first_char = name.chars().next().unwrap_or('A');
                if self.is_in_class() && first_char.is_ascii_lowercase() {
                    // Load 'this'
                    let this_var = self.resolve_nonmodule("this");
                    self.emit_variable_load(this_var, span);
                    // Emit getter call (0 args)
                    self.emit_call_ast(0, name, true, span);
                } else {
                    // Module variable
                    let index = self.module_variable(name, span);
                    self.emit_at(Instruction::LoadModuleVar(index), span);
                }
            }
        }
    }

    /// Compile an assignment to a target.
    #[inline(never)]
    fn compile_assign_ast(&mut self, target: &AssignTarget, value: &Expr, span: Span) {
        // Compile value first
        self.compile_expr_ast(value);

        match target {
            AssignTarget::Variable(name) => {
                let variable = self.resolve_nonmodule(name);
                match variable {
                    Variable::Local(index) => {
                        let slot = index.to_stack_slot(self.in_function);
                        self.emit_at(Instruction::StoreLocal(slot.as_u8()), span);
                    }
                    Variable::Upvalue(index) => {
                        self.emit_at(Instruction::StoreUpvalue(index), span);
                    }
                    Variable::Module => {
                        let index = self.module_variable(name, span);
                        self.emit_at(Instruction::StoreModuleVar(index), span);
                    }
                }
            }
            AssignTarget::Field(name) => {
                self.compile_field_store_ast(name, span);
            }
            AssignTarget::StaticField(name) => {
                self.compile_static_field_store_ast(name, span);
            }
            AssignTarget::ModuleVariable(name) => {
                let index = self.module_variable(name, span);
                self.emit_at(Instruction::StoreModuleVar(index), span);
            }
        }
    }

    // ─── Field access ─────────────────────────────────────────────────

    /// Load an instance field: `_fieldName`
    #[inline(never)]
    fn compile_field_load_ast(&mut self, name: &str, span: Span) {
        let field_index = self.resolve_field_index(name, span);

        // Load 'this'
        self.load_this_for_field(span);
        self.emit_at(Instruction::LoadField(field_index as u8), span);
    }

    /// Store to an instance field (value already on stack): `_fieldName = ...`
    fn compile_field_store_ast(&mut self, name: &str, span: Span) {
        let field_index = self.resolve_field_index(name, span);

        // Value is already on stack from compile_assign_ast.
        // Load 'this' so stack is [value, this].
        self.load_this_for_field(span);
        self.emit_at(Instruction::StoreField(field_index as u8), span);
    }

    /// Resolve a field name to its index in the enclosing class.
    fn resolve_field_index(&mut self, name: &str, span: Span) -> usize {
        let mut field_index: usize = 255;

        let class_info_rc = self.get_enclosing_class();
        if let Some(ref class_info_rc) = class_info_rc {
            let info = class_info_rc.borrow();
            if info.is_foreign {
                drop(info);
                self.error_at_span(span, "Cannot define fields in a foreign class");
            } else if info.in_static {
                drop(info);
                self.error_at_span(span, "Cannot use an instance field in a static method");
            } else {
                drop(info);
                match class_info_rc.borrow_mut().add_field(name.to_string()) {
                    Some(idx) => field_index = idx,
                    None => {
                        self.error_at_span(span, "A class can only have 255 fields.");
                    }
                }
            }
        } else {
            self.error_at_span(
                span,
                "Cannot reference a field outside of a class definition",
            );
        }

        field_index
    }

    /// Load `this` for field access, handling upvalue resolution.
    fn load_this_for_field(&mut self, span: Span) {
        if self.in_function {
            let variable = self.resolve_nonmodule("this");
            self.emit_variable_load(variable, span);
        } else {
            self.emit_at(Instruction::LoadLocal(0), span);
        }
    }

    /// Load a static field: `__fieldName`
    #[inline(never)]
    fn compile_static_field_load_ast(&mut self, name: &str, span: Span) {
        if self.get_enclosing_class().is_none() {
            self.error_at_span(
                span,
                "Cannot use a static field outside of a class definition",
            );
            return;
        }
        self.ensure_static_field_local(name, span);
        let variable = self.resolve_nonmodule(name);
        match variable {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_at(Instruction::LoadLocal(slot.as_u8()), span);
            }
            Variable::Upvalue(index) => {
                self.emit_at(Instruction::LoadUpvalue(index), span);
            }
            Variable::Module => {
                let index = self.module_variable(name, span);
                self.emit_at(Instruction::LoadModuleVar(index), span);
            }
        }
    }

    /// Store to a static field (value already on stack).
    fn compile_static_field_store_ast(&mut self, name: &str, span: Span) {
        if self.get_enclosing_class().is_none() {
            self.error_at_span(
                span,
                "Cannot use a static field outside of a class definition",
            );
            return;
        }
        self.ensure_static_field_local(name, span);
        let variable = self.resolve_nonmodule(name);
        match variable {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_at(Instruction::StoreLocal(slot.as_u8()), span);
            }
            Variable::Upvalue(index) => {
                self.emit_at(Instruction::StoreUpvalue(index), span);
            }
            Variable::Module => {
                let index = self.module_variable(name, span);
                self.emit_at(Instruction::StoreModuleVar(index), span);
            }
        }
    }

    /// Ensure a static field exists as a local in the class body scope.
    /// Mirrors the existing `static_field()` in classes.rs.
    fn ensure_static_field_local(&mut self, name: &str, span: Span) {
        if self.enclosing_class.is_some() {
            // Current scope is the class body compiler.
            if self.resolve_local(name).is_none() {
                self.add_local(name.to_string());
                self.emit_at(Instruction::Null, span);
            }
        } else if let Some(ancestor_idx) = self.find_enclosing_class_ancestor() {
            if self.ancestors[ancestor_idx].resolve_local(name).is_none() {
                if self.ancestors[ancestor_idx].locals.len() >= MAX_LOCALS {
                    self.error_at_span(span, TOO_MANY_LOCALS);
                    return;
                }
                let depth = self.ancestors[ancestor_idx].scope_depth;
                self.ancestors[ancestor_idx].locals.push(Local {
                    name: name.to_string(),
                    depth,
                    is_upvalue: false,
                });
                self.ancestors[ancestor_idx]
                    .code
                    .push(Instruction::Null, span);
            }
        }
    }

    // ─── Dot call / subscript ─────────────────────────────────────────

    /// Compile the arguments of a call, and return how many there are.
    #[inline(never)]
    fn compile_arguments_ast(
        &mut self,
        args: &Option<Vec<Expr>>,
        block_arg: &Option<Box<Expr>>,
    ) -> u8 {
        let mut count = 0;
        for arg in args.iter().flatten().chain(block_arg.as_deref()) {
            self.compile_expr_ast(arg);
            count += 1;
        }
        count
    }

    #[inline(never)]
    fn compile_subscript_ast(&mut self, args: &[Expr], span: Span) {
        for arg in args {
            self.compile_expr_ast(arg);
        }
        // Build getter signature: [_], [_,_], etc.
        let mut sig = String::from("[");
        for i in 0..args.len() {
            if i > 0 {
                sig.push(',');
            }
            sig.push('_');
        }
        sig.push(']');
        self.current_span = span;
        self.call_method(args.len(), &sig);
    }

    #[inline(never)]
    fn compile_subscript_assign_ast(&mut self, args: &[Expr], value: &Expr, span: Span) {
        for arg in args {
            self.compile_expr_ast(arg);
        }
        self.compile_expr_ast(value);
        // Build setter signature: [_]=(_), [_,_]=(_), etc.
        let mut sig = String::from("[");
        for i in 0..args.len() {
            if i > 0 {
                sig.push(',');
            }
            sig.push('_');
        }
        sig.push_str("]=(_)");
        self.current_span = span;
        self.call_method(args.len() + 1, &sig);
    }

    /// Emit a method call instruction (mirrors `emit_call` in parser.rs).
    #[inline(never)]
    fn emit_call_ast(&mut self, arg_count: u8, method_name: &str, is_getter: bool, span: Span) {
        let sig_type = if is_getter {
            MethodSignatureType::Getter
        } else {
            MethodSignatureType::Method
        };
        let signature =
            MethodSignature::new(String::from(method_name), sig_type, arg_count as usize);
        let signature_string = signature.to_signature_string();
        let method_symbol = self.method_symbol(&signature_string);

        if arg_count > MAX_ARGUMENTS {
            self.error_at_span(span, "Too many arguments");
            return;
        }
        let instruction = Instruction::Call(arg_count, method_symbol);
        self.emit_at(instruction, span);
    }

    // ─── String interpolation ─────────────────────────────────────────

    #[inline(never)]
    fn compile_interpolation_ast(&mut self, parts: &[InterpolationPart], span: Span) {
        // List.new()
        let mut last = Span::point(span.start);
        self.current_span = last;
        self.load_core_variable("List");
        self.call_method(0, "new()");

        for part in parts {
            match part {
                InterpolationPart::String(bytes) => {
                    let string_value = self.vm.new_string_from_bytes(bytes.clone());
                    let idx = self.make_constant(string_value);
                    self.emit_at(Instruction::Constant(idx), last);
                    self.call_method(1, "addCore_(_)");
                }
                InterpolationPart::Expr(expr) => {
                    self.compile_expr_ast(expr);
                    last = expr.span;
                    self.current_span = last;
                    self.call_method(1, "addCore_(_)");
                }
            }
        }

        self.current_span = span;
        self.call_method(0, "join()");
    }

    // ─── List / Map literals ──────────────────────────────────────────

    #[inline(never)]
    fn compile_list_ast(&mut self, elements: &[Expr], span: Span) {
        self.current_span = Span::point(span.start);
        self.load_core_variable("List");
        self.call_method(0, "new()");
        for elem in elements {
            self.compile_expr_ast(elem);
            self.current_span = elem.span;
            self.call_method(1, "addCore_(_)");
        }
    }

    #[inline(never)]
    fn compile_map_ast(&mut self, entries: &[MapEntry], span: Span) {
        self.current_span = Span::point(span.start);
        self.load_core_variable("Map");
        self.call_method(0, "new()");
        for entry in entries {
            self.compile_expr_ast(&entry.key);
            self.compile_expr_ast(&entry.value);
            self.current_span = entry.value.span;
            self.call_method(2, "addCore_(_,_)");
        }
    }

    // ─── Super ────────────────────────────────────────────────────────

    #[inline(never)]
    fn compile_super_ast(&mut self, call: &SuperExpr, span: Span) {
        let Some(class) = self.get_enclosing_class() else {
            self.error_at_span(span, "Cannot use 'super' outside of a method.");
            return;
        };

        // Load 'this'
        let variable = self.resolve_nonmodule("this");
        self.emit_variable_load(variable, Span::point(span.start));

        for child in call.children() {
            self.compile_expr_ast(child);
        }

        let arity = call.children().count();
        let mut sig_type = if call.value.is_some() {
            MethodSignatureType::Setter
        } else if call.args.is_some() || call.block_arg.is_some() {
            MethodSignatureType::Method
        } else {
            MethodSignatureType::Getter
        };
        let name = if let Some((name, _)) = &call.method {
            name.clone()
        } else {
            let enclosing = class.borrow().current_signature.clone();
            let Some(enclosing) = enclosing else {
                self.error_at_span(span, "Cannot use 'super' outside of a method.");
                return;
            };
            if enclosing.sig_type == MethodSignatureType::Initializer {
                if sig_type != MethodSignatureType::Method {
                    self.error_at_span(
                        span,
                        "A superclass constructor must have an argument list.",
                    );
                }
                sig_type = MethodSignatureType::Initializer;
            }
            enclosing.name
        };

        if arity > MAX_ARGUMENTS as usize {
            self.error_at_span(span, "Too many arguments");
            return;
        }
        let symbol =
            self.method_symbol(&MethodSignature::new(name, sig_type, arity).to_signature_string());
        // The superclass is filled in when the method is bound. Every super call
        // in a function has the same one, so they can share a constant.
        let superclass = self.make_constant(Value::Null);
        self.emit_at(Instruction::Super(arity as u8, symbol, superclass), span);
    }

    // ─── Block / Closure ──────────────────────────────────────────────

    #[inline(never)]
    fn compile_block_ast(&mut self, block: &BlockExpr, span: Span) {
        self.push_scope();
        self.begin_scope();

        // Add parameters as locals
        for param in &block.params {
            self.add_local(param.name.clone());
        }

        // Compile body
        match &block.body {
            BlockBody::Expression(expr) => {
                self.compile_expr_ast(expr);
            }
            BlockBody::Statements(definitions) => {
                if definitions.is_empty() {
                    self.emit_at(Instruction::Null, span);
                } else {
                    for def in definitions {
                        self.compile_definition_ast(def);
                    }
                    // Statement bodies implicitly return null
                    self.emit_at(Instruction::Null, span);
                }
            }
        }

        self.emit_at(Instruction::Return, span);

        let child_state = self.pop_scope();

        // Merge child diagnostics back into parent
        self.diagnostics.extend(child_state.diagnostics);

        if child_state.had_error {
            self.had_error = true;
        }

        self.emit_closure(
            child_state.code,
            String::from("<block>"),
            block.params.len(),
            child_state.upvalues,
            span,
        );
    }
}

// ─── Utility functions ──────────────────────────────────────────────────────

/// Map a `BinaryOp` to the Wren method name.
fn binary_op_method(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Subtract => "-",
        BinaryOp::Multiply => "*",
        BinaryOp::Divide => "/",
        BinaryOp::Modulo => "%",
        BinaryOp::LessThan => "<",
        BinaryOp::GreaterThan => ">",
        BinaryOp::LessEqual => "<=",
        BinaryOp::GreaterEqual => ">=",
        BinaryOp::Equal => "==",
        BinaryOp::NotEqual => "!=",
        BinaryOp::BitwiseAnd => "&",
        BinaryOp::BitwiseOr => "|",
        BinaryOp::BitwiseXor => "^",
        BinaryOp::LeftShift => "<<",
        BinaryOp::RightShift => ">>",
        BinaryOp::Range => "..",
        BinaryOp::RangeInclusive => "...",
    }
}

/// Build a `call(...)` method signature for the given arity.
fn build_call_signature(arity: usize) -> String {
    if arity == 0 {
        return String::from("call()");
    }
    let mut sig = String::from("call(");
    for i in 0..arity {
        if i > 0 {
            sig.push(',');
        }
        sig.push('_');
    }
    sig.push(')');
    sig
}
