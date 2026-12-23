//! Bytecode emission, scope management, and variable resolution
//!
//! This module contains the Compiler methods responsible for emitting bytecode
//! instructions, managing scopes, and resolving variables.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;
use wren_syntax::ast::Diagnostic;
use wren_syntax::span::Span;

use crate::function::UpvalueCapture;
use crate::value::Value;
use crate::Instruction;

use super::code::{Code, Jump};
use super::types::*;
use super::Compiler;

impl Compiler<'_> {
    // ─── Error reporting ──────────────────────────────────────────

    /// Report error at a source span (primary API).
    pub(crate) fn error(&mut self, message: &str) {
        let span = self.current_span;
        self.error_at_span(span, message);
    }

    /// Report error at a specific source span.
    pub(crate) fn error_at_span(&mut self, span: Span, message: &str) {
        self.had_error = true;

        self.diagnostics.push(Diagnostic::error(message, span));
    }

    // ─── Bytecode emission ────────────────────────────────────────

    /// Emit an instruction
    pub(crate) fn emit_instruction(&mut self, instruction: Instruction) {
        self.code.push(instruction, self.current_span);
    }

    /// Add a constant to the constant table
    pub(crate) fn make_constant(&mut self, value: Value) -> u16 {
        self.code.constant(value).unwrap_or_else(|| {
            self.error("A function may only contain 65536 unique constants.");
            0
        })
    }

    /// The symbol of a method, given its full signature.
    pub(crate) fn method_symbol(&mut self, signature: &str) -> u16 {
        let symbol = self.vm.intern_method(signature);
        u16::try_from(symbol).unwrap_or_else(|_| {
            self.error("Method limit of 65535 reached.");
            0
        })
    }

    /// Emit a forward jump, to be completed by [`patch_jump`](Self::patch_jump).
    pub(crate) fn emit_jump(&mut self, instruction: Instruction, span: Span) -> Jump {
        self.current_span = span;
        self.code.push_jump(instruction, span)
    }

    /// Make `jump` go to the next instruction. `skipped` is the code that is
    /// jumped over.
    pub(crate) fn patch_jump(&mut self, jump: Jump, skipped: Span) {
        if !self.code.patch_jump(jump) {
            self.error_jump_too_far(skipped);
        }
    }

    /// Report the error where `skipped` ends.
    pub(crate) fn error_jump_too_far(&mut self, skipped: Span) {
        let end = Span::new(skipped.end.saturating_sub(1), skipped.end);
        self.error_at_span(end, "Too much code to jump over.");
    }

    /// Emit a closure over a function that was just compiled.
    pub(crate) fn emit_closure(
        &mut self,
        code: Code,
        name: String,
        arity: usize,
        captures: Vec<UpvalueCapture>,
        span: Span,
    ) {
        let capture_count = captures.len();
        let function = code.into_function(name, arity, captures);
        let constant = self.make_constant(self.vm.store_function(function));
        self.current_span = span;
        self.code.push_closure(constant, capture_count, span);
    }

    /// Begin a new scope
    pub(crate) fn begin_scope(&mut self) {
        self.scope_depth += 1;
    }

    /// End current scope
    pub(crate) fn end_scope(&mut self) {
        let scope_end_ip = self.code.len() as u32;

        self.scope_depth -= 1;

        // Pop all locals in this scope
        while !self.locals.is_empty() && self.locals.last().unwrap().depth > self.scope_depth {
            let local = self.locals.pop().unwrap();
            {
                // After pop, self.locals.len() == the slot index of the popped local.
                let slot = self.locals.len() as u8;
                if let Some(pos) = self
                    .code
                    .open_locals
                    .iter()
                    .rposition(|(_, s, _)| *s == slot)
                {
                    let (name, slot, start) = self.code.open_locals.remove(pos);
                    self.code.debug_locals.push(DebugLocal {
                        name,
                        slot,
                        start,
                        end: scope_end_ip,
                    });
                }
            }
            // If this local is captured as an upvalue, close it
            if local.is_upvalue {
                self.emit_instruction(Instruction::CloseUpvalue);
            } else {
                self.emit_instruction(Instruction::Pop);
            }
        }
    }

    /// Pop the locals at or above the given depth before a `break` or
    /// `continue`. They stay in scope for the code after it.
    pub(crate) fn discard_locals(&mut self, depth: i32) {
        for local in self.locals.iter().rev() {
            if local.depth < depth {
                break;
            }
            let instruction = if local.is_upvalue {
                Instruction::CloseUpvalue
            } else {
                Instruction::Pop
            };
            self.code.push_untracked(instruction, self.current_span);
        }
    }

    /// Call a method with given arity
    pub(crate) fn call_method(&mut self, arg_count: usize, signature: &str) {
        let symbol = self.method_symbol(signature);
        if arg_count > MAX_ARGUMENTS as usize {
            self.error("Too many arguments to method call");
            return;
        }
        self.emit_instruction(Instruction::Call(arg_count as u8, symbol));
    }

    /// Load a class that is built into every module, such as `List`. The code
    /// that uses it does not name it, so local variables do not matter.
    pub(crate) fn load_core_variable(&mut self, name: &str) {
        let index = self.module_variable(name, self.current_span);
        self.emit_instruction(Instruction::LoadModuleVar(index));
    }

    /// Add local variable
    pub(crate) fn add_local(&mut self, name: String) {
        // Check if variable already exists in current scope
        let mut is_duplicate = false;
        for local in self.locals.iter().rev() {
            if local.depth < self.scope_depth {
                break;
            }
            if local.name == name {
                is_duplicate = true;
                break;
            }
        }

        if is_duplicate {
            self.error("Variable already declared in this scope");
            // Continue to add the local anyway to avoid cascading errors
        }

        // Check if we've exceeded the maximum number of locals
        if self.locals.len() >= MAX_LOCALS {
            self.error(TOO_MANY_LOCALS);
            return;
        }

        let slot = self.locals.len() as u8; // new local's stack slot (= its index)
        self.locals.push(Local {
            name,
            depth: self.scope_depth,
            is_upvalue: false,
        });
        if self.vm.records_debug_info() {
            let name = self.locals.last().unwrap().name.clone();
            self.code
                .open_locals
                .push((name, slot, self.code.len() as u32));
        }
    }

    /// Resolve local variable
    pub(crate) fn resolve_local(&self, name: &str) -> Option<usize> {
        for (i, local) in self.locals.iter().enumerate().rev() {
            if local.name == name {
                return Some(i);
            }
        }
        None
    }

    /// Find an upvalue by walking the ancestors stack.
    ///
    /// Searches from innermost ancestor to outermost for a local variable
    /// matching `name`. When found, marks it as an upvalue and threads
    /// upvalue entries through each intermediate scope back to `self`.
    pub(crate) fn find_upvalue(&mut self, name: &str) -> Option<u8> {
        if self.ancestors.is_empty() {
            return None;
        }

        let num_ancestors = self.ancestors.len();

        // Search ancestors from innermost (parent) to outermost (root).
        let mut found_level: Option<usize> = None;
        let mut found_local_index: Option<usize> = None;

        for level in (0..num_ancestors).rev() {
            let ancestor = &self.ancestors[level];

            // If we hit the method boundary (ancestor has enclosing_class)
            // and the name isn't a static field, stop looking.
            // Following C wren: wren_compiler.c line 1584
            if !name.starts_with('_') && ancestor.enclosing_class.is_some() {
                return None;
            }

            // Try to find it as a local in this ancestor
            if let Some(local_index) = ancestor.resolve_local(name) {
                found_level = Some(level);
                found_local_index = Some(local_index);
                break;
            }
        }

        let found_level = found_level?;
        let local_index = found_local_index?;

        // Mark the local as captured
        self.ancestors[found_level].locals[local_index].is_upvalue = true;

        // Thread upvalues through each intermediate ancestor scope
        // between `found_level + 1` and the current (self) scope.
        let mut capture = UpvalueCapture::Local(local_index as u8);
        for level in found_level + 1..=num_ancestors {
            let (upvalues, code) = match self.ancestors.get_mut(level) {
                Some(ancestor) => (&mut ancestor.upvalues, &mut ancestor.code),
                None => (&mut self.upvalues, &mut self.code),
            };
            let index = upvalues.iter().position(|&known| known == capture);
            let index = index.unwrap_or_else(|| {
                upvalues.push(capture);
                if self.vm.records_debug_info() {
                    code.debug_upvalues.push(name.into());
                }
                upvalues.len() - 1
            });
            let Ok(index) = u8::try_from(index) else {
                self.error("Too many closure variables in function");
                return Some(0);
            };
            capture = UpvalueCapture::Upvalue(index);
        }
        match capture {
            UpvalueCapture::Local(index) | UpvalueCapture::Upvalue(index) => Some(index),
        }
    }

    /// Resolve a non-module variable (local or upvalue)
    pub(crate) fn resolve_nonmodule(&mut self, name: &str) -> Variable {
        // Try local first
        if let Some(index) = self.resolve_local(name) {
            return Variable::Local(LocalIndex(index));
        }

        // Try upvalue (walks up parent chain automatically)
        if let Some(upvalue_index) = self.find_upvalue(name) {
            return Variable::Upvalue(upvalue_index);
        }

        // Not found - must be module-level
        Variable::Module
    }

    /// The index of a module variable that is used at `span`. If it does not exist,
    /// it is declared, in the hope that the code defines it later.
    pub(crate) fn module_variable(&mut self, name: &str, span: Span) -> u16 {
        // Variables of earlier compilations in this module, and built-in ones.
        if let Some(index) = self.vm.find_module_variable(name) {
            return self.module_variable_index(index, span);
        }
        if let Some(&position) = self.module_variable_positions.get(name) {
            return self.module_variables[position].index;
        }
        self.add_module_variable(name, span, Some(span))
            .unwrap_or(0)
    }

    /// Define a module variable, and return its index. Reports an error if that is
    /// not possible.
    pub(crate) fn define_module_variable(&mut self, name: &str, span: Span) -> Option<u16> {
        if self.module_variable_count() >= MAX_MODULE_VARIABLES {
            self.error_at_span(span, TOO_MANY_MODULE_VARIABLES);
            return None;
        }
        if self.vm.find_module_variable(name).is_some() {
            self.error_at_span(span, "Module variable is already defined.");
            return None;
        }
        let Some(&position) = self.module_variable_positions.get(name) else {
            return self.add_module_variable(name, span, None);
        };

        let variable = &mut self.module_variables[position];
        let index = variable.index;
        if variable.first_use.take().is_none() {
            self.error_at_span(span, "Module variable is already defined.");
            return None;
        }
        // Classes can be used before their definition, but other variables would
        // still be null.
        if name.starts_with(|c: char| c.is_ascii_lowercase()) {
            let message = format!("Variable '{name}' referenced before this definition");
            self.error_at_span(span, &message);
            return None;
        }
        Some(index)
    }

    fn module_variable_count(&self) -> usize {
        self.vm.module_variable_count() + self.module_variables.len()
    }

    fn module_variable_index(&mut self, index: usize, span: Span) -> u16 {
        u16::try_from(index).unwrap_or_else(|_| {
            self.error_at_span(span, TOO_MANY_MODULE_VARIABLES);
            0
        })
    }

    fn add_module_variable(
        &mut self,
        name: &str,
        span: Span,
        first_use: Option<Span>,
    ) -> Option<u16> {
        let count = self.module_variable_count();
        if count >= MAX_MODULE_VARIABLES {
            self.error_at_span(span, TOO_MANY_MODULE_VARIABLES);
            return None;
        }
        let index = count as u16;
        self.module_variable_positions
            .insert(name.to_string(), self.module_variables.len());
        self.module_variables.push(ModuleVariable {
            name: name.to_string(),
            index,
            first_use,
        });
        Some(index)
    }

    // ── Loop management ──────────────────────────────────────────────

    /// Start tracking a new loop
    pub(crate) fn start_loop(&mut self) {
        let new_loop = Loop {
            start: self.code.label(),
            exit_jump: None, // Set by test_exit_loop
            breaks: Vec::new(),
            scope_depth: self.scope_depth,
            enclosing: self.current_loop.take(),
        };
        self.current_loop = Some(Box::new(new_loop));
    }

    /// Emit test to exit loop and track the jump
    pub(crate) fn test_exit_loop(&mut self) {
        let exit_jump = self.emit_jump(Instruction::JumpIf(0), self.current_span);
        if let Some(ref mut loop_info) = self.current_loop {
            loop_info.exit_jump = Some(exit_jump);
        }
    }

    /// End the current loop and patch all jumps. `body` is its last part.
    pub(crate) fn end_loop(&mut self, body: Span) {
        if let Some(loop_info) = self.current_loop.take() {
            let mut reaches = self.code.push_loop(loop_info.start, self.current_span);
            for jump in loop_info.exit_jump.into_iter().chain(loop_info.breaks) {
                reaches &= self.code.patch_jump(jump);
            }
            if !reaches {
                self.error_jump_too_far(body);
            }

            // Restore enclosing loop
            self.current_loop = loop_info.enclosing;
        }
    }
}
