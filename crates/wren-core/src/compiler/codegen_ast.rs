//! AST → Bytecode code generation pass.
//!
//! This module implements the second half of the two-pass compilation pipeline.
//! Phase 1 (parsing) is handled by `wren-syntax` which produces an AST.
//! Phase 2 (codegen) walks the AST and emits `Instruction`s, `Value` constants,
//! and source-span mappings — the same output format as the old single-pass compiler.
//!
//! The codegen reuses all existing `Compiler` infrastructure: `emit_instruction`,
//! `make_constant`, `emit_jump`/`patch_jump`, `begin_scope`/`end_scope`,
//! `push_scope`/`pop_scope`, `resolve_nonmodule`, `call_method`, etc.

use wren_syntax::ast::*;
use wren_syntax::span::Span;

use crate::compiler::Instruction;

use super::types::*;
use super::Compiler;

// ─── Helpers ─────────────────────────────────────────────────────────────────

impl Compiler<'_> {
    /// Emit an instruction with an AST span.
    ///
    /// Also sets `current_span` so that subsequent instructions emitted by
    /// shared helpers (e.g. `call_method`, `end_scope`) inherit the same span.
    pub(crate) fn emit_at(&mut self, instruction: Instruction, span: Span) {
        self.current_span = span;
        self.emit_instruction(instruction);
    }

    /// Emit a jump instruction with a span, returning the index for patching.
    pub(crate) fn emit_jump_at(&mut self, instruction: Instruction, span: Span) -> usize {
        self.current_span = span;
        self.emit_jump(instruction)
    }

    // ─── Module / Definitions ─────────────────────────────────────────

    /// Top-level entry: compile a parsed [`Module`] into bytecode.
    pub(crate) fn compile_module_ast(&mut self, module: &Module) -> bool {
        for def in &module.definitions {
            self.compile_definition_ast(def);
        }

        // Check for undefined forward-referenced module variables.
        if !self.had_error {
            let undefined_vars: Vec<_> = self
                .module_variables
                .iter()
                .filter(|var| {
                    var.value.is_none() && self.vm.find_module_variable(&var.name).is_none()
                })
                .map(|var| {
                    (
                        var.name.clone(),
                        var.first_use_span.unwrap_or(Span::point(0)),
                    )
                })
                .collect();
            for (name, use_span) in undefined_vars {
                self.error_at_span(
                    use_span,
                    &format!("Variable '{name}' is used but not defined."),
                );
            }
        }

        !self.had_error
    }

    pub(crate) fn compile_definition_ast(&mut self, def: &Definition) {
        match &def.kind {
            DefinitionKind::Class(class) => {
                self.compile_class_ast(class, &def.attributes);
            }
            DefinitionKind::Variable(var) => {
                self.compile_var_decl_ast(var);
            }
            DefinitionKind::Import(import) => {
                self.compile_import_ast(import);
            }
            DefinitionKind::Statement(stmt) => {
                self.compile_stmt_ast(stmt);
            }
        }
    }

    // ─── Variable Declaration ─────────────────────────────────────────

    fn compile_var_decl_ast(&mut self, var: &VarDecl) {
        let span = var.name_span;
        let line = self.line_for_span(span);

        if var.name.len() > 64 {
            self.error_at_span(span, "Variable name cannot be longer than 64 characters.");
        }

        // Compile initializer (or Null)
        if let Some(ref init) = var.initializer {
            self.compile_expr_ast(init);
        } else {
            self.emit_at(Instruction::Null, span);
        }

        // Define variable
        if self.scope_depth < 0 {
            // Module-level
            let module_index = self.define_module_variable(&var.name, line);
            if module_index == -1 {
                self.error_at_span(span, "Module variable is already defined.");
            } else if module_index == -3 {
                self.error_at_span(
                    span,
                    &format!("Variable '{}' referenced before this definition", var.name),
                );
            } else {
                self.emit_at(Instruction::StoreModuleVar(module_index as u16), span);
                self.emit_at(Instruction::Pop, span);
            }
        } else {
            // Local
            self.add_local(var.name.clone());
        }
    }

    // ─── Import ───────────────────────────────────────────────────────

    fn compile_import_ast(&mut self, import: &ImportStmt) {
        let span = import.module_span;

        // Module name string constant
        let module_value = self.vm.new_string(&import.module_name);
        let module_const = self.make_constant(module_value);
        self.emit_at(Instruction::ImportModule(module_const), span);
        self.emit_at(Instruction::Pop, span);

        // Import variables
        for var in &import.variables {
            let var_span = var.name_span;
            let var_line = self.line_for_span(var_span);

            let source_value = self.vm.new_string(&var.name);
            let source_const = self.make_constant(source_value);
            self.emit_at(Instruction::ImportVariable(source_const), var_span);

            let dest_name = var.alias.as_deref().unwrap_or(&var.name);

            if self.scope_depth < 0 {
                let var_index = self.define_module_variable(dest_name, var_line);
                if var_index >= 0 {
                    self.emit_at(Instruction::StoreModuleVar(var_index as u16), var_span);
                    self.emit_at(Instruction::Pop, var_span);
                } else if var_index == -1 {
                    self.error_at_span(var_span, "Module variable is already defined.");
                }
            } else {
                self.add_local(dest_name.to_string());
            }
        }
    }

    // ─── Statements ───────────────────────────────────────────────────

    fn compile_stmt_ast(&mut self, stmt: &Stmt) {
        let span = stmt.span;

        match &stmt.kind {
            StmtKind::Expression(expr) => {
                self.compile_expr_ast(expr);
                self.emit_at(Instruction::Pop, span);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.compile_expr_ast(condition);
                let if_jump = self.emit_jump_at(Instruction::JumpIf(0xFFFF), span);

                self.compile_stmt_ast(then_branch);

                if let Some(else_br) = else_branch {
                    let else_jump = self.emit_jump_at(Instruction::Jump(0xFFFF), span);
                    self.patch_jump(if_jump);
                    self.compile_stmt_ast(else_br);
                    self.patch_jump(else_jump);
                } else {
                    self.patch_jump(if_jump);
                }
            }
            StmtKind::While { condition, body } => {
                let loop_start = self.bytecode.len();
                self.start_loop(loop_start);

                self.compile_expr_ast(condition);
                self.test_exit_loop();

                {
                    let body_start = self.bytecode.len();
                    if let Some(ref mut loop_info) = self.current_loop {
                        loop_info.body = body_start;
                    }
                }
                self.compile_stmt_ast(body);
                self.end_loop();
            }
            StmtKind::For {
                variable,
                variable_span,
                sequence,
                body,
            } => {
                self.compile_for_ast(variable, variable_span, sequence, body);
            }
            StmtKind::Return(expr) => {
                let in_initializer = self
                    .get_enclosing_class()
                    .as_ref()
                    .is_some_and(|c| c.borrow().is_initializer);

                if let Some(return_expr) = expr {
                    if in_initializer {
                        self.error_at_span(span, "A constructor cannot return a value");
                    }
                    self.compile_expr_ast(return_expr);
                } else if in_initializer {
                    self.emit_at(Instruction::LoadLocal(0), span);
                } else {
                    self.emit_at(Instruction::Null, span);
                }
                self.emit_at(Instruction::Return, span);
            }
            StmtKind::Break => {
                if self.current_loop.is_none() {
                    self.error_at_span(span, "Cannot use 'break' outside of a loop");
                    return;
                }
                let scope_depth = self.current_loop.as_ref().unwrap().scope_depth;
                self.discard_locals(scope_depth + 1);
                self.emit_at(Instruction::Jump(0xFFFF), span);
            }
            StmtKind::Continue => {
                if self.current_loop.is_none() {
                    self.error_at_span(span, "Cannot use 'continue' outside of a loop");
                    return;
                }
                let (scope_depth, loop_start) = {
                    let l = self.current_loop.as_ref().unwrap();
                    (l.scope_depth, l.start)
                };
                self.discard_locals(scope_depth + 1);
                let offset = self.bytecode.len() - loop_start + 1;
                if offset > 0xffff {
                    self.error_at_span(span, "Loop body too large");
                } else {
                    self.emit_at(Instruction::Loop(offset as u16), span);
                }
            }
            StmtKind::Block(definitions) => {
                self.begin_scope();
                for def in definitions {
                    self.compile_definition_ast(def);
                }
                self.end_scope();
            }
            StmtKind::VarDecl(var) => {
                self.compile_var_decl_ast(var);
            }
        }
    }

    /// For-loop desugaring (matches existing compiler behavior exactly).
    fn compile_for_ast(&mut self, var_name: &str, _var_span: &Span, sequence: &Expr, body: &Stmt) {
        let span = sequence.span;

        self.begin_scope();

        // var seq_ = <sequence>
        self.compile_expr_ast(sequence);
        let seq_index = LocalIndex(self.locals.len());
        self.add_local(String::from("seq "));
        let seq_slot = seq_index.to_stack_slot(self.in_function);

        // var iter_ = null
        self.emit_at(Instruction::Null, span);
        let iter_index = LocalIndex(self.locals.len());
        self.add_local(String::from("iter "));
        let iter_slot = iter_index.to_stack_slot(self.in_function);

        // while (iter_ = seq_.iterate(iter_))
        let loop_start = self.bytecode.len();
        self.start_loop(loop_start);

        self.emit_at(Instruction::LoadLocal(seq_slot.as_u8()), span);
        self.emit_at(Instruction::LoadLocal(iter_slot.as_u8()), span);
        self.call_method(1, "iterate(_)");
        self.emit_at(Instruction::StoreLocal(iter_slot.as_u8()), span);
        self.test_exit_loop();

        // var <variable> = seq_.iteratorValue(iter_)
        self.emit_at(Instruction::LoadLocal(seq_slot.as_u8()), span);
        self.emit_at(Instruction::LoadLocal(iter_slot.as_u8()), span);
        self.call_method(1, "iteratorValue(_)");

        self.begin_scope();
        self.add_local(var_name.to_string());

        // body
        {
            let body_start = self.bytecode.len();
            if let Some(ref mut loop_info) = self.current_loop {
                loop_info.body = body_start;
            }
        }
        self.compile_stmt_ast(body);

        self.end_scope();
        self.end_loop();
        self.end_scope();
    }
}
