//! Bytecode emission, scope management, and variable resolution
//!
//! This module contains the Compiler methods responsible for emitting bytecode
//! instructions, managing scopes, and resolving variables.

use wren_syntax::ast::Diagnostic;
use wren_syntax::span::Span;

use crate::compiler::Instruction;
use crate::value::Value;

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
        self.bytecode.push(instruction);
        self.source_spans.push(self.current_span);
    }

    /// Add a constant to the constant table
    pub(crate) fn make_constant(&mut self, value: Value) -> u16 {
        // Deduplicate constants: check if this value already exists
        for (i, existing) in self.constants.iter().enumerate() {
            match (&value, existing) {
                (Value::Number(a), Value::Number(b)) => {
                    if a.to_bits() == b.to_bits() {
                        return i as u16;
                    }
                }
                (Value::Null, Value::Null)
                | (Value::True, Value::True)
                | (Value::False, Value::False) => {
                    return i as u16;
                }
                (Value::String(a), Value::String(b)) => {
                    // StringIds are deduped — same id means same content.
                    if a == b {
                        return i as u16;
                    }
                }
                (Value::Function(_), Value::Function(_)) => {
                    // Functions are not deduped — never merge.
                }
                _ => {}
            }
        }

        if self.constants.len() >= 0x10000 {
            self.error("Too many constants in one chunk");
            return 0;
        }

        self.constants.push(value);
        (self.constants.len() - 1) as u16
    }

    /// Emit a jump instruction and return its location for later patching
    /// Returns the offset of the jump's placeholder operand
    pub(crate) fn emit_jump(&mut self, instruction: Instruction) -> usize {
        self.bytecode.push(instruction);
        self.source_spans.push(self.current_span);
        self.bytecode.len() - 1
    }

    /// Patch a previously emitted jump instruction
    pub(crate) fn patch_jump(&mut self, index: usize) {
        let jump = self.bytecode.len() - index - 1;
        if jump > 0xffff {
            self.error("Too much code to jump over");
            return;
        }

        self.bytecode[index] = match self.bytecode[index] {
            Instruction::JumpIf(_) => Instruction::JumpIf(jump as u16),
            Instruction::Jump(_) => Instruction::Jump(jump as u16),
            Instruction::Or(_) => Instruction::Or(jump as u16),
            Instruction::And(_) => Instruction::And(jump as u16),
            _ => panic!("Expected jump instruction"),
        };
    }

    /// Begin a new scope
    pub(crate) fn begin_scope(&mut self) {
        self.scope_depth += 1;
    }

    /// End current scope
    pub(crate) fn end_scope(&mut self) {
        #[cfg(feature = "debug")]
        let scope_end_ip = self.bytecode.len() as u32;

        self.scope_depth -= 1;

        // Pop all locals in this scope
        while !self.locals.is_empty() && self.locals.last().unwrap().depth > self.scope_depth {
            let local = self.locals.pop().unwrap();
            #[cfg(feature = "debug")]
            {
                // After pop, self.locals.len() == the slot index of the popped local.
                let slot = self.locals.len() as u8;
                if let Some(pos) = self
                    .open_locals
                    .iter()
                    .rposition(|(_, s, _)| *s == slot)
                {
                    let (name, slot, start) = self.open_locals.remove(pos);
                    self.debug_locals.push(DebugLocal {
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

    /// Discard locals at or above the given depth (for break/continue)
    /// Emits runtime instructions but doesn't modify the locals array -
    /// the locals will be properly removed by end_scope()
    pub(crate) fn discard_locals(&mut self, depth: i32) {
        // Iterate over locals that need to be discarded, but don't remove them yet
        let mut _count = 0;
        for i in (0..self.locals.len()).rev() {
            if self.locals[i].depth >= depth {
                _count += 1;
                // If this local is captured as an upvalue, close it
                if self.locals[i].is_upvalue {
                    self.emit_instruction(Instruction::CloseUpvalue);
                } else {
                    self.emit_instruction(Instruction::Pop);
                }
            } else {
                break;
            }
        }
    }

    /// Call a method with given arity
    pub(crate) fn call_method(&mut self, arg_count: usize, signature: &str) {
        let symbol = self.vm.intern_method(signature);
        let opcode = match arg_count {
            0 => Instruction::Call0(symbol as u16),
            1 => Instruction::Call1(symbol as u16),
            2 => Instruction::Call2(symbol as u16),
            3 => Instruction::Call3(symbol as u16),
            4 => Instruction::Call4(symbol as u16),
            5 => Instruction::Call5(symbol as u16),
            6 => Instruction::Call6(symbol as u16),
            7 => Instruction::Call7(symbol as u16),
            8 => Instruction::Call8(symbol as u16),
            9 => Instruction::Call9(symbol as u16),
            10 => Instruction::Call10(symbol as u16),
            11 => Instruction::Call11(symbol as u16),
            12 => Instruction::Call12(symbol as u16),
            13 => Instruction::Call13(symbol as u16),
            14 => Instruction::Call14(symbol as u16),
            15 => Instruction::Call15(symbol as u16),
            16 => Instruction::Call16(symbol as u16),
            _ => {
                self.error("Too many arguments to method call");
                return;
            }
        };
        self.emit_instruction(opcode);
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
                self.open_locals.push((name, slot, self.bytecode.len() as u32));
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
    pub(crate) fn start_loop(&mut self, loop_start: usize) {
        let new_loop = Loop {
            start: loop_start,
            exit_jump: 0, // Will be set by test_exit_loop
            body: 0,      // Will be set when compiling loop body
            scope_depth: self.scope_depth,
            enclosing: self.current_loop.take(),
        };
        self.current_loop = Some(Box::new(new_loop));
    }

    /// Emit test to exit loop and track the jump
    pub(crate) fn test_exit_loop(&mut self) {
        let exit_jump = self.emit_jump(Instruction::JumpIf(0xFFFF));
        if let Some(ref mut loop_info) = self.current_loop {
            loop_info.exit_jump = exit_jump;
        }
    }

    /// End the current loop and patch all jumps
    pub(crate) fn end_loop(&mut self) {
        if let Some(loop_info) = self.current_loop.take() {
            // Emit loop instruction to jump back to start
            let offset = self.bytecode.len() - loop_info.start + 1;
            if offset > 0xffff {
                self.error("Loop body too large");
            } else {
                self.emit_instruction(Instruction::Loop(offset as u16));
            }

            // Patch the exit jump
            self.patch_jump(loop_info.exit_jump);

            // Find and patch all break statements (Jump(0xFFFF) placeholders)
            let mut i = loop_info.body;
            while i < self.bytecode.len() {
                if matches!(self.bytecode[i], Instruction::Jump(0xFFFF)) {
                    // Patch the break jump to exit the loop
                    self.patch_jump(i);
                }
                i += 1;
            }

            // Restore enclosing loop
            self.current_loop = loop_info.enclosing;
        }
    }
}
