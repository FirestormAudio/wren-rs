//! Expression compilation
//!
//! This module handles AST → bytecode codegen for all expression forms:
//! variables, fields, static fields, literals, operators, method calls,
//! subscripts, super calls, blocks/closures, string interpolation, etc.

use wren_syntax::ast::*;
use wren_syntax::span::Span;

use crate::compiler::Instruction;
use crate::value::Value;

use super::types::MethodSignature;
use super::types::*;
use super::Compiler;

impl Compiler<'_> {
    // ─── Expressions ──────────────────────────────────────────────────

    pub(crate) fn compile_expr_ast(&mut self, expr: &Expr) {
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
            ExprKind::Binary {
                left, op, right, ..
            } => {
                self.compile_expr_ast(left);
                self.compile_expr_ast(right);
                // For common arithmetic/comparison operators, emit specialized
                // numeric fast-path instructions that inline the Num case and
                // fall back to normal method dispatch for non-Num operands.
                if let Some(fast_instr_fn) = numeric_fast_path_instruction(*op) {
                    let method_name = binary_op_method(*op);
                    let sig = MethodSignature::new(
                        String::from(method_name),
                        MethodSignatureType::Method,
                        1,
                    );
                    let sig_string = sig.to_signature_string();
                    let symbol = self.vm.intern_method(&sig_string) as u16;
                    self.emit_at(fast_instr_fn(symbol), span);
                } else {
                    let method_name = binary_op_method(*op);
                    self.emit_call_ast(1, method_name, false, span);
                }
            }
            ExprKind::LogicalAnd { left, right } => {
                self.compile_expr_ast(left);
                let jump = self.emit_jump_at(Instruction::And(0xFFFF), span);
                self.compile_expr_ast(right);
                self.patch_jump(jump);
            }
            ExprKind::LogicalOr { left, right } => {
                self.compile_expr_ast(left);
                let jump = self.emit_jump_at(Instruction::Or(0xFFFF), span);
                self.compile_expr_ast(right);
                self.patch_jump(jump);
            }
            ExprKind::Is { value, type_expr } => {
                self.compile_expr_ast(value);
                self.compile_expr_ast(type_expr);
                self.emit_call_ast(1, "is", false, span);
            }
            ExprKind::Conditional {
                condition,
                then_expr,
                else_expr,
            } => {
                self.compile_expr_ast(condition);
                let if_jump = self.emit_jump_at(Instruction::JumpIf(0xFFFF), span);
                self.compile_expr_ast(then_expr);
                let else_jump = self.emit_jump_at(Instruction::Jump(0xFFFF), span);
                self.patch_jump(if_jump);
                self.compile_expr_ast(else_expr);
                self.patch_jump(else_jump);
            }
            ExprKind::DotCall {
                receiver,
                method,
                args,
                block_arg,
                ..
            } => {
                self.compile_dot_call_ast(receiver, method, args, block_arg);
            }
            ExprKind::Subscript { receiver, args } => {
                self.compile_subscript_ast(receiver, args);
            }
            ExprKind::SubscriptAssign {
                receiver,
                args,
                value,
            } => {
                self.compile_subscript_assign_ast(receiver, args, value);
            }
            ExprKind::Assign { target, value, .. } => {
                self.compile_assign_ast(target, value, span);
            }
            ExprKind::SetterCall {
                receiver,
                name,
                value,
                ..
            } => {
                // obj.prop = value
                self.compile_expr_ast(receiver);
                self.compile_expr_ast(value);
                let setter_name = format!("{name}=");
                self.emit_call_ast(1, &setter_name, false, span);
            }
            ExprKind::BlockArg(block) => {
                self.compile_block_ast(block, span);
            }
            ExprKind::ImplicitThisCall {
                method,
                args,
                block_arg,
                ..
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
                self.emit_variable_load(variable, span);
                // Compile args
                let mut arg_count: u8 = 0;
                if let Some(arg_list) = args {
                    for arg in arg_list {
                        self.compile_expr_ast(arg);
                        arg_count += 1;
                    }
                }
                // Block arg
                if let Some(block) = block_arg {
                    self.compile_expr_ast(block);
                    arg_count += 1;
                }
                self.emit_call_ast(arg_count, method, is_getter, span);
            }
            ExprKind::ImplicitThisSetter { name, value, .. } => {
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
                        self.emit_at(Instruction::StoreUpvalue(index as u8), span);
                    }
                    Variable::Module => {
                        // True implicit this setter: this.name = value
                        let this_var = self.resolve_nonmodule("this");
                        self.emit_variable_load(this_var, span);
                        self.compile_expr_ast(value);
                        let setter_name = format!("{name}=");
                        self.emit_call_ast(1, &setter_name, false, span);
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                // call() syntax — shouldn't normally appear from parser
                self.compile_expr_ast(callee);
                for arg in args {
                    self.compile_expr_ast(arg);
                }
                let sig = build_call_signature(args.len());
                self.call_method(args.len(), &sig);
            }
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
                self.emit_at(Instruction::LoadUpvalue(index as u8), span);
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
    fn compile_variable_load_ast(&mut self, name: &str, span: Span) {
        let variable = self.resolve_nonmodule(name);
        match variable {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_at(Instruction::LoadLocal(slot.as_u8()), span);
            }
            Variable::Upvalue(index) => {
                self.emit_at(Instruction::LoadUpvalue(index as u8), span);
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
                    let line = self.line_for_span(span);
                    let mut module_index = self.find_module_variable(name);
                    if module_index == -1 {
                        // Implicit forward reference
                        module_index = self.declare_module_variable(name, line, span);
                    }
                    self.emit_at(Instruction::LoadModuleVar(module_index as u16), span);
                }
            }
        }
    }

    /// Compile an assignment to a target.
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
                        self.emit_at(Instruction::StoreUpvalue(index as u8), span);
                    }
                    Variable::Module => {
                        let line = self.line_for_span(span);
                        let mut module_index = self.find_module_variable(name);
                        if module_index == -1 {
                            module_index = self.declare_module_variable(name, line, span);
                        }
                        self.emit_at(Instruction::StoreModuleVar(module_index as u16), span);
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
                let line = self.line_for_span(span);
                let mut module_index = self.find_module_variable(name);
                if module_index == -1 {
                    module_index = self.declare_module_variable(name, line, span);
                }
                self.emit_at(Instruction::StoreModuleVar(module_index as u16), span);
            }
        }
    }

    // ─── Field access ─────────────────────────────────────────────────

    /// Load an instance field: `_fieldName`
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
                self.emit_at(Instruction::LoadUpvalue(index as u8), span);
            }
            Variable::Module => {
                let mut module_index = self.find_module_variable(name);
                if module_index == -1 {
                    let line = self.line_for_span(span);
                    module_index = self.declare_module_variable(name, line, span);
                }
                self.emit_at(Instruction::LoadModuleVar(module_index as u16), span);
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
                self.emit_at(Instruction::StoreUpvalue(index as u8), span);
            }
            Variable::Module => {
                let mut module_index = self.find_module_variable(name);
                if module_index == -1 {
                    let line = self.line_for_span(span);
                    module_index = self.declare_module_variable(name, line, span);
                }
                self.emit_at(Instruction::StoreModuleVar(module_index as u16), span);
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
                let depth = self.ancestors[ancestor_idx].scope_depth;
                self.ancestors[ancestor_idx].locals.push(Local {
                    name: name.to_string(),
                    depth,
                    is_upvalue: false,
                });
                self.ancestors[ancestor_idx]
                    .bytecode
                    .push(Instruction::Null);
                self.ancestors[ancestor_idx].source_spans.push(span);
            }
        }
    }

    // ─── Dot call / subscript ─────────────────────────────────────────

    fn compile_dot_call_ast(
        &mut self,
        receiver: &Expr,
        method: &str,
        args: &Option<Vec<Expr>>,
        block_arg: &Option<Box<Expr>>,
    ) {
        self.compile_expr_ast(receiver);

        let mut arg_count: u8 = 0;
        if let Some(arg_list) = args {
            for arg in arg_list {
                self.compile_expr_ast(arg);
                arg_count += 1;
            }
        }
        if let Some(block) = block_arg {
            self.compile_expr_ast(block);
            arg_count += 1;
        }

        let is_getter = args.is_none() && block_arg.is_none();
        let span = receiver.span;
        self.emit_call_ast(arg_count, method, is_getter, span);
    }

    fn compile_subscript_ast(&mut self, receiver: &Expr, args: &[Expr]) {
        self.compile_expr_ast(receiver);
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
        self.call_method(args.len(), &sig);
    }

    fn compile_subscript_assign_ast(&mut self, receiver: &Expr, args: &[Expr], value: &Expr) {
        self.compile_expr_ast(receiver);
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
        self.call_method(args.len() + 1, &sig);
    }

    /// Emit a method call instruction (mirrors `emit_call` in parser.rs).
    fn emit_call_ast(&mut self, arg_count: u8, method_name: &str, is_getter: bool, span: Span) {
        let sig_type = if is_getter {
            MethodSignatureType::Getter
        } else {
            MethodSignatureType::Method
        };
        let signature =
            MethodSignature::new(String::from(method_name), sig_type, arg_count as usize);
        let signature_string = signature.to_signature_string();
        let method_symbol = self.vm.intern_method(&signature_string);

        let instruction = match arg_count {
            0 => Instruction::Call0(method_symbol as u16),
            1 => Instruction::Call1(method_symbol as u16),
            2 => Instruction::Call2(method_symbol as u16),
            3 => Instruction::Call3(method_symbol as u16),
            4 => Instruction::Call4(method_symbol as u16),
            5 => Instruction::Call5(method_symbol as u16),
            6 => Instruction::Call6(method_symbol as u16),
            7 => Instruction::Call7(method_symbol as u16),
            8 => Instruction::Call8(method_symbol as u16),
            9 => Instruction::Call9(method_symbol as u16),
            10 => Instruction::Call10(method_symbol as u16),
            11 => Instruction::Call11(method_symbol as u16),
            12 => Instruction::Call12(method_symbol as u16),
            13 => Instruction::Call13(method_symbol as u16),
            14 => Instruction::Call14(method_symbol as u16),
            15 => Instruction::Call15(method_symbol as u16),
            16 => Instruction::Call16(method_symbol as u16),
            _ => {
                self.error_at_span(span, "Too many arguments");
                return;
            }
        };
        self.emit_at(instruction, span);
    }

    // ─── String interpolation ─────────────────────────────────────────

    fn compile_interpolation_ast(&mut self, parts: &[InterpolationPart], span: Span) {
        // List.new()
        self.load_core_variable("List");
        self.call_method(0, "new()");

        for part in parts {
            match part {
                InterpolationPart::String(bytes) => {
                    let string_value = self.vm.new_string_from_bytes(bytes.clone());
                    let idx = self.make_constant(string_value);
                    self.emit_at(Instruction::Constant(idx), span);
                    self.call_method(1, "addCore_(_)");
                }
                InterpolationPart::Expr(expr) => {
                    self.compile_expr_ast(expr);
                    self.call_method(1, "addCore_(_)");
                }
            }
        }

        self.call_method(0, "join()");
    }

    // ─── List / Map literals ──────────────────────────────────────────

    fn compile_list_ast(&mut self, elements: &[Expr], _span: Span) {
        self.load_core_variable("List");
        self.call_method(0, "new()");
        for elem in elements {
            self.compile_expr_ast(elem);
            self.call_method(1, "addCore_(_)");
        }
    }

    fn compile_map_ast(&mut self, entries: &[MapEntry], _span: Span) {
        self.load_core_variable("Map");
        self.call_method(0, "new()");
        for entry in entries {
            self.compile_expr_ast(&entry.key);
            self.compile_expr_ast(&entry.value);
            self.call_method(2, "addCore_(_,_)");
        }
    }

    // ─── Super ────────────────────────────────────────────────────────

    fn compile_super_ast(&mut self, super_expr: &SuperExpr, span: Span) {
        let enclosing_class = self.get_enclosing_class();
        if enclosing_class.is_none() {
            self.error_at_span(span, "Cannot use 'super' outside of a method.");
            self.emit_at(Instruction::Null, span);
            return;
        }

        let class_rc = enclosing_class.as_ref().unwrap();
        let in_static = class_rc.borrow().in_static;

        if in_static {
            self.emit_at(Instruction::LoadLocal(0), span);
            return;
        }

        // Load 'this'
        let variable = self.resolve_nonmodule("this");
        self.emit_variable_load(variable, span);

        match super_expr {
            SuperExpr::Named { method, args, .. } => {
                let mut arg_count: u8 = 0;
                if let Some(arg_list) = args {
                    for arg in arg_list {
                        self.compile_expr_ast(arg);
                        arg_count += 1;
                    }
                }
                self.emit_super_call_ast(arg_count, method, span);
            }
            SuperExpr::Unnamed { args } => {
                let signature = {
                    let sig_option = class_rc.borrow().current_signature.clone();
                    sig_option
                };
                let enclosing_sig = match &signature {
                    Some(sig) => sig.clone(),
                    None => {
                        self.error_at_span(span, "super() requires an enclosing method");
                        return;
                    }
                };
                let mut arg_count: u8 = 0;
                for arg in args {
                    self.compile_expr_ast(arg);
                    arg_count += 1;
                }
                // Create a signature with the enclosing method's name and type,
                // but with the arity from this super call
                let super_sig = MethodSignature::new(
                    enclosing_sig.name.clone(),
                    enclosing_sig.sig_type,
                    arg_count as usize,
                );
                self.emit_super_call_with_signature(arg_count, &super_sig, span);
            }
            SuperExpr::Bare => {
                let is_in_initializer = class_rc.borrow().is_initializer;
                if is_in_initializer {
                    self.error_at_span(span, "A constructor must have parentheses.");
                    return;
                }
                let signature = class_rc.borrow().current_signature.clone();
                let enclosing_sig = match &signature {
                    Some(sig) => sig.clone(),
                    None => {
                        self.error_at_span(span, "super requires an enclosing method");
                        return;
                    }
                };
                // Bare `super` always calls the getter with the same name (0 arity)
                let getter_sig = MethodSignature::new(
                    enclosing_sig.name.clone(),
                    MethodSignatureType::Getter,
                    0,
                );
                self.emit_super_call_with_signature(0, &getter_sig, span);
            }
        }
    }

    /// Emit a Super* instruction using the enclosing method's signature.
    /// This is used for `super()` and `super` (bare) calls.
    fn emit_super_call_with_signature(
        &mut self,
        arg_count: u8,
        enclosing_sig: &MethodSignature,
        span: Span,
    ) {
        // Use the enclosing method's signature type for the super call
        let signature_string = enclosing_sig.to_signature_string();
        let method_symbol = self.vm.intern_method(&signature_string);

        let instruction = match arg_count {
            0 => Instruction::Super0(method_symbol as u16, 0xFFFF),
            1 => Instruction::Super1(method_symbol as u16, 0xFFFF),
            2 => Instruction::Super2(method_symbol as u16, 0xFFFF),
            3 => Instruction::Super3(method_symbol as u16, 0xFFFF),
            4 => Instruction::Super4(method_symbol as u16, 0xFFFF),
            5 => Instruction::Super5(method_symbol as u16, 0xFFFF),
            6 => Instruction::Super6(method_symbol as u16, 0xFFFF),
            7 => Instruction::Super7(method_symbol as u16, 0xFFFF),
            8 => Instruction::Super8(method_symbol as u16, 0xFFFF),
            9 => Instruction::Super9(method_symbol as u16, 0xFFFF),
            10 => Instruction::Super10(method_symbol as u16, 0xFFFF),
            11 => Instruction::Super11(method_symbol as u16, 0xFFFF),
            12 => Instruction::Super12(method_symbol as u16, 0xFFFF),
            13 => Instruction::Super13(method_symbol as u16, 0xFFFF),
            14 => Instruction::Super14(method_symbol as u16, 0xFFFF),
            15 => Instruction::Super15(method_symbol as u16, 0xFFFF),
            16 => Instruction::Super16(method_symbol as u16, 0xFFFF),
            _ => {
                self.error_at_span(span, "Too many arguments");
                return;
            }
        };
        self.emit_at(instruction, span);
    }

    /// Emit a Super* instruction for named super calls like `super.foo()`.
    fn emit_super_call_ast(&mut self, arg_count: u8, method_name: &str, span: Span) {
        let is_in_initializer = self
            .get_enclosing_class()
            .as_ref()
            .is_some_and(|c| c.borrow().is_initializer);

        let sig_type = if is_in_initializer {
            MethodSignatureType::Initializer
        } else if arg_count == 0 {
            MethodSignatureType::Getter
        } else {
            MethodSignatureType::Method
        };

        let signature =
            MethodSignature::new(String::from(method_name), sig_type, arg_count as usize);
        let signature_string = signature.to_signature_string();
        let method_symbol = self.vm.intern_method(&signature_string);

        let instruction = match arg_count {
            0 => Instruction::Super0(method_symbol as u16, 0xFFFF),
            1 => Instruction::Super1(method_symbol as u16, 0xFFFF),
            2 => Instruction::Super2(method_symbol as u16, 0xFFFF),
            3 => Instruction::Super3(method_symbol as u16, 0xFFFF),
            4 => Instruction::Super4(method_symbol as u16, 0xFFFF),
            5 => Instruction::Super5(method_symbol as u16, 0xFFFF),
            6 => Instruction::Super6(method_symbol as u16, 0xFFFF),
            7 => Instruction::Super7(method_symbol as u16, 0xFFFF),
            8 => Instruction::Super8(method_symbol as u16, 0xFFFF),
            9 => Instruction::Super9(method_symbol as u16, 0xFFFF),
            10 => Instruction::Super10(method_symbol as u16, 0xFFFF),
            11 => Instruction::Super11(method_symbol as u16, 0xFFFF),
            12 => Instruction::Super12(method_symbol as u16, 0xFFFF),
            13 => Instruction::Super13(method_symbol as u16, 0xFFFF),
            14 => Instruction::Super14(method_symbol as u16, 0xFFFF),
            15 => Instruction::Super15(method_symbol as u16, 0xFFFF),
            16 => Instruction::Super16(method_symbol as u16, 0xFFFF),
            _ => {
                self.error_at_span(span, "Too many arguments");
                return;
            }
        };
        self.emit_at(instruction, span);
    }

    // ─── Block / Closure ──────────────────────────────────────────────

    fn compile_block_ast(&mut self, block: &BlockExpr, span: Span) {
        let mut function = crate::objects::ObjFunction::new();
        function.arity = block.params.len();
        function.name = Some(String::from("<block>"));

        let parent_in_function = self.in_function;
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

        let mut body_bytecode = child_state.bytecode;
        let mut body_constants = child_state.constants;
        let mut body_spans = child_state.source_spans;

        // Run optimization passes on the closure body.
        if !child_state.had_error {
            let intern_fn = |name: &str| -> u32 { self.vm.intern_method(name) };
            super::optimize::optimize_function_body(
                &mut body_bytecode,
                &mut body_constants,
                &mut body_spans,
                &intern_fn,
            );
        }

        function.instructions = body_bytecode;
        function.constants = body_constants;
        function.source_spans = body_spans;
        function.debug_locals = child_state.debug_locals;
        function.upvalue_count = child_state.num_upvalues;

        function.upvalue_captures = (0..child_state.num_upvalues)
            .map(|i| {
                let is_local = child_state.upvalues[i].is_local;
                let index = child_state.upvalues[i].index;
                let stack_index = if is_local {
                    LocalIndex(index).to_stack_slot(parent_in_function).0
                } else {
                    index
                };
                if is_local {
                    crate::objects::UpvalueCapture::Local(stack_index as u8)
                } else {
                    crate::objects::UpvalueCapture::Upvalue(stack_index as u8)
                }
            })
            .collect();

        // Merge child diagnostics back into parent
        self.diagnostics.extend(child_state.diagnostics);

        if child_state.had_error {
            self.had_error = true;
            if self.first_error_line == 0 {
                self.first_error_line = child_state.first_error_line;
            }
        }

        let function_value = self.vm.store_function(function);
        let constant_index = self.make_constant(function_value);
        self.emit_at(Instruction::Closure(constant_index), span);
    }
}

// ─── Utility functions ──────────────────────────────────────────────────────

/// Returns a constructor for the specialized numeric fast-path instruction
/// for the given binary operator, or `None` if no fast-path exists.
fn numeric_fast_path_instruction(op: BinaryOp) -> Option<fn(u16) -> Instruction> {
    match op {
        BinaryOp::Add => Some(Instruction::AddNumFallback),
        BinaryOp::Subtract => Some(Instruction::SubNumFallback),
        BinaryOp::Multiply => Some(Instruction::MulNumFallback),
        BinaryOp::Divide => Some(Instruction::DivNumFallback),
        BinaryOp::Modulo => Some(Instruction::ModNumFallback),
        BinaryOp::LessThan => Some(Instruction::LtNumFallback),
        BinaryOp::GreaterThan => Some(Instruction::GtNumFallback),
        BinaryOp::LessEqual => Some(Instruction::LteNumFallback),
        BinaryOp::GreaterEqual => Some(Instruction::GteNumFallback),
        // ==, !=, bitwise ops, range ops — no fast path (need special semantics)
        _ => None,
    }
}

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
