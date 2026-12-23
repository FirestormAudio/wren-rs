//! Bytecode emission, scope management, and variable resolution
//!
//! This module contains the Compiler methods responsible for emitting bytecode
//! instructions, managing scopes, and resolving variables.

use wren_syntax::ast::Diagnostic;
use wren_syntax::span::Span;

use crate::compiler::Instruction;
use crate::objects::UpvalueCapture;
use crate::value::Value;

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

        let line = self.line_for_span(span);
        if self.first_error_line == 0 {
            self.first_error_line = line;
        }

        self.diagnostics.push(Diagnostic::error(message, span));
    }

    /// Convert a source span to a 1-based line number.
    pub(crate) fn line_for_span(&self, span: Span) -> usize {
        if self.source.is_empty() {
            return 0;
        }
        span.start_line_col(self.source).0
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
            self.error("Too many different method names.");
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
        #[cfg(feature = "debug")]
        let scope_end_ip = self.code.len() as u32;

        self.scope_depth -= 1;

        // Pop all locals in this scope
        while !self.locals.is_empty() && self.locals.last().unwrap().depth > self.scope_depth {
            let local = self.locals.pop().unwrap();
            #[cfg(feature = "debug")]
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

    /// Load a core library variable (List, Map, String, etc.)
    pub(crate) fn load_core_variable(&mut self, name: &str) {
        // Core variables like List and Map are defined in core.wren
        // They should be available as module-level variables
        let var = self.resolve_nonmodule(name);

        match var {
            Variable::Local(index) => {
                let slot = index.to_stack_slot(self.in_function);
                self.emit_instruction(Instruction::LoadLocal(slot.as_u8()));
            }
            Variable::Upvalue(index) => {
                // Upvalues use direct indexing (no adjustment needed)
                self.emit_instruction(Instruction::LoadUpvalue(index as u8));
            }
            Variable::Module => {
                // Look up or declare as module variable
                let line = self.line_for_span(self.current_span);
                let mut module_index = self.find_module_variable(name);
                if module_index == -1 {
                    // Forward reference
                    module_index = self.declare_module_variable(name, line, self.current_span);
                }
                self.emit_instruction(Instruction::LoadModuleVar(module_index as u16));
            }
        }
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
        // Slot 0 is reserved for closure/receiver, so we can have at most 255 user locals
        if self.locals.len() >= 256 {
            self.error("Cannot have more than 255 local variables in scope");
            return;
        }

        #[cfg(feature = "debug")]
        let slot = self.locals.len() as u8; // new local's stack slot (= its index)
        self.locals.push(Local {
            name,
            depth: self.scope_depth,
            is_upvalue: false,
        });
        #[cfg(feature = "debug")]
        {
            if crate::vm::debug::is_attached() {
                let name = self.locals.last().unwrap().name.clone();
                self.code
                    .open_locals
                    .push((name, slot, self.code.len() as u32));
            }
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

    /// Add an upvalue to this compiler's function
    pub(crate) fn add_upvalue(&mut self, is_local: bool, index: usize) -> usize {
        // Look for an existing upvalue with the same properties
        for i in 0..self.num_upvalues {
            let upvalue = &self.upvalues[i];
            if upvalue.index == index && upvalue.is_local == is_local {
                return i;
            }
        }

        // Create a new upvalue
        if self.num_upvalues >= MAX_UPVALUES {
            self.error("Too many closure variables in function");
            return 0;
        }

        self.upvalues[self.num_upvalues] = CompilerUpvalue { is_local, index };
        self.num_upvalues += 1;
        self.num_upvalues - 1
    }

    /// Find an upvalue by walking the ancestors stack.
    ///
    /// Searches from innermost ancestor to outermost for a local variable
    /// matching `name`. When found, marks it as an upvalue and threads
    /// upvalue entries through each intermediate scope back to `self`.
    pub(crate) fn find_upvalue(&mut self, name: &str) -> Option<usize> {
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
        let mut current_is_local = true;
        let mut current_index = local_index;

        for level in (found_level + 1)..num_ancestors {
            current_index = self.ancestors[level].add_upvalue(current_is_local, current_index);
            current_is_local = false;
        }

        // Finally, add the upvalue to the current (innermost) compiler
        Some(self.add_upvalue(current_is_local, current_index))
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

    /// Find a module variable by name, returns its index or -1 if not found
    /// First checks the VM for already-defined variables, then checks the current compilation
    pub(crate) fn find_module_variable(&self, name: &str) -> isize {
        // First check the VM for existing module variables (from previous compilations like core.wren)
        if let Some(index) = self.vm.find_module_variable(name) {
            return index as isize;
        }

        // Then check the compiler's module variables for this compilation
        // module_variables stays on the Compiler (never saved/restored in push_scope)
        let vm_count = self.vm.module_variable_count();
        for (local_index, var) in self.module_variables.iter().enumerate() {
            if var.name == name {
                // Return index adjusted by VM's existing count
                return (vm_count + local_index) as isize;
            }
        }
        -1
    }

    /// Declare a module variable (implicitly, for forward references)
    /// Returns the index of the variable
    pub(crate) fn declare_module_variable(
        &mut self,
        name: &str,
        _line: usize,
        use_span: Span,
    ) -> isize {
        // First check VM for existing definition
        if let Some(index) = self.vm.find_module_variable(name) {
            return index as isize;
        }

        let vm_count = self.vm.module_variable_count();

        // Check if already declared in this compilation
        for var in &self.module_variables {
            if var.name == name {
                return var.index as isize;
            }
        }

        // Not found, implicitly declare it
        let local_index = self.module_variables.len();
        let actual_index = vm_count + local_index;
        self.module_variables.push(ModuleVariable {
            name: name.to_string(),
            value: None, // None = implicitly declared, not yet defined
            index: actual_index,
            first_use_span: Some(use_span),
        });
        actual_index as isize
    }

    pub(crate) fn define_module_variable(&mut self, name: &str, _line: usize) -> isize {
        // Check if VM already has this variable (from core.wren)
        if let Some(_index) = self.vm.find_module_variable(name) {
            // Already defined in VM - this is an error (redefinition)
            return -1;
        }

        let vm_count = self.vm.module_variable_count();

        // Check if already declared in this compilation
        for var in &mut self.module_variables {
            if var.name == name {
                if var.value.is_some() {
                    // Already explicitly defined - error
                    return -1;
                }
                // Was implicitly declared (value is None), now explicitly defining
                // Check if it's a "localname" (starts with lowercase) that was referenced
                // during initialization (C wren returns -3 for this case)
                let first_char = name.chars().next().unwrap_or('A');
                if first_char.is_ascii_lowercase() {
                    // This was implicitly declared during init and is a localname
                    // Return -3 to signal "referenced before definition"
                    return -3;
                }
                var.value = Some(Value::Null); // Placeholder, actual value set at runtime
                return var.index as isize;
            }
        }

        // Not found, create new definition
        let local_index = self.module_variables.len();
        let actual_index = vm_count + local_index;
        self.module_variables.push(ModuleVariable {
            name: name.to_string(),
            value: Some(Value::Null), // Placeholder
            index: actual_index,
            first_use_span: None,
        });
        actual_index as isize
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
