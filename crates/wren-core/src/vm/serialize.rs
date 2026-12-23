//! Bytecode serializer — translates Rust `Instruction` IR to C Wren bytecode.
//!
//! The C Wren VM uses a flat `uint8_t` byte stream with inline operands.
//! This module maps each Rust `Instruction` variant to its C `CODE_*`
//! equivalent(s), handling:
//!
//! - `LoadLocal(0..8)` specialization
//! - Jump offset recalculation (instruction index → byte offset)
//! - `Closure` upvalue inlining
//! - `maxSlots` calculation

use crate::compiler::Instruction;
use crate::objects::{ObjFunction, UpvalueCapture};
use crate::pools::FunctionPool;
use crate::value::Value;

use super::opcodes::*;

/// Maps a source byte offset to a 1-based line number. Built once per module
/// source so per-instruction lookups are cheap (binary search over line starts).
pub struct LineTable {
    /// Byte offset of the start of each line. Empty means "no source" → line 0.
    line_starts: Vec<usize>,
}

impl LineTable {
    /// Build a line table from source text.
    pub fn new(source: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        LineTable { line_starts }
    }

    /// An empty table whose `line_at` is always 0 (for sourceless paths).
    pub fn empty() -> Self {
        LineTable {
            line_starts: Vec::new(),
        }
    }

    /// The 1-based line containing `offset`, or 0 if this table is empty or
    /// `offset` is `usize::MAX` (the sentinel for synthetic trailer instructions).
    pub fn line_at(&self, offset: usize) -> i32 {
        if self.line_starts.is_empty() || offset == usize::MAX {
            return 0;
        }
        match self.line_starts.binary_search(&offset) {
            Ok(i) => (i + 1) as i32,
            Err(i) => i as i32,
        }
    }
}

/// The result of serializing a function's bytecode for the C VM.
#[derive(Debug)]
pub struct SerializedFunction {
    /// Raw C bytecode stream.
    pub code: Vec<u8>,
    /// Maximum number of stack slots required (for `ObjFn.maxSlots`).
    pub max_slots: i32,
    /// Nested functions found in the constant pool, serialized recursively.
    /// Maps Rust constant-pool index → `SerializedFunction`.
    pub nested_functions: Vec<(u16, SerializedFunction, ObjFunction)>,
    /// One 1-based source line per bytecode byte (length == `code.len()`).
    /// All zeros when serialized without source (e.g. the bytecode-only path).
    pub source_lines: Vec<i32>,
    /// Per-local debug info, remapped to byte offsets. Empty unless compiled
    /// under an attached debugger.
    pub debug_locals: Vec<crate::compiler::types::DebugLocal>,
}

/// Serialize a Rust `ObjFunction`'s instructions into C-compatible bytecode.
///
/// This is the main entry point. It processes the instruction stream in two
/// passes:
/// 1. Emit C opcodes + operands, recording an instruction-index → byte-offset
///    map and collecting jump patch sites.
/// 2. Patch all jump/loop offsets from instruction-index-based to byte-based.
///
/// `line_table` maps source byte offsets to 1-based line numbers. Pass
/// `&LineTable::empty()` for call sites that do not have the source text
/// (those will produce all-zero source-line entries, preserving old behavior).
pub fn serialize(
    function: &ObjFunction,
    function_pool: &FunctionPool,
    line_table: &LineTable,
) -> SerializedFunction {
    let instructions = &function.instructions;
    let constants = &function.constants;

    // First pass: emit bytes, track offsets, collect jump patches.
    let mut code: Vec<u8> = Vec::with_capacity(instructions.len() * 3);
    // Map from Rust instruction index → byte offset in `code`.
    let mut offset_map: Vec<usize> = Vec::with_capacity(instructions.len() + 1);
    // Pending jump patches: (byte offset of the 2-byte operand, rust instruction target index, is_backward).
    let mut jump_patches: Vec<(usize, usize, bool)> = Vec::new();
    let mut stack_depth: i32 = 0;
    let mut max_slots: i32 = 0;
    // Nested functions to serialize recursively.
    let mut nested_functions: Vec<(u16, SerializedFunction, ObjFunction)> = Vec::new();

    for (i, instr) in instructions.iter().enumerate() {
        offset_map.push(code.len());

        match *instr {
            // ── Loads ───────────────────────────────────────────────
            Instruction::LoadLocal(slot) => {
                emit_load_local(&mut code, slot);
                stack_depth += 1;
            }
            Instruction::LoadUpvalue(idx) => {
                code.push(CODE_LOAD_UPVALUE);
                code.push(idx);
                stack_depth += 1;
            }
            Instruction::LoadModuleVar(idx) => {
                code.push(CODE_LOAD_MODULE_VAR);
                emit_u16(&mut code, idx);
                stack_depth += 1;
            }
            Instruction::LoadFieldThis(field) => {
                code.push(CODE_LOAD_FIELD_THIS);
                code.push(field);
                stack_depth += 1;
            }
            Instruction::LoadField(field) => {
                code.push(CODE_LOAD_FIELD);
                code.push(field);
                // pops instance, pushes value → net 0
            }

            // ── Stores ──────────────────────────────────────────────
            // Note: The C VM's STORE_LOCAL/UPVALUE/MODULE_VAR all peek
            // (stack effect 0) — they write TOS to the target slot but
            // do NOT pop the value.  The value remains on the stack.
            Instruction::StoreLocal(slot) => {
                code.push(CODE_STORE_LOCAL);
                code.push(slot);
                // stack effect 0: value stays on stack
            }
            Instruction::StoreUpvalue(idx) => {
                code.push(CODE_STORE_UPVALUE);
                code.push(idx);
                // stack effect 0
            }
            Instruction::StoreModuleVar(idx) => {
                code.push(CODE_STORE_MODULE_VAR);
                emit_u16(&mut code, idx);
                // stack effect 0
            }
            Instruction::StoreFieldThis(field) => {
                code.push(CODE_STORE_FIELD_THIS);
                code.push(field);
                // pops value, pushes value → net 0 (C semantics)
            }
            Instruction::StoreField(field) => {
                code.push(CODE_STORE_FIELD);
                code.push(field);
                // pops instance+value, pushes value → net -1
                stack_depth -= 1;
            }

            // ── Constants & stack ops ───────────────────────────────
            Instruction::Constant(idx) => {
                code.push(CODE_CONSTANT);
                emit_u16(&mut code, idx);
                stack_depth += 1;
            }
            Instruction::Null => {
                code.push(CODE_NULL);
                stack_depth += 1;
            }
            Instruction::False => {
                code.push(CODE_FALSE);
                stack_depth += 1;
            }
            Instruction::True => {
                code.push(CODE_TRUE);
                stack_depth += 1;
            }
            Instruction::Pop => {
                code.push(CODE_POP);
                stack_depth -= 1;
            }

            // ── Calls ───────────────────────────────────────────────
            Instruction::Call(args, symbol) => {
                code.push(CODE_CALL_0 + args);
                emit_u16(&mut code, symbol);
                stack_depth -= i32::from(args); // pops receiver + args, pushes result
            }
            Instruction::Super(args, symbol, superclass) => {
                code.push(CODE_SUPER_0 + args);
                emit_u16(&mut code, symbol);
                emit_u16(&mut code, superclass);
                stack_depth -= i32::from(args);
            }

            // ── Jumps ───────────────────────────────────────────────
            Instruction::Jump(offset) => {
                code.push(CODE_JUMP);
                let patch_pos = code.len();
                emit_u16(&mut code, 0); // placeholder
                                        // Target = current instruction index + 1 + offset
                let target = i + 1 + offset as usize;
                jump_patches.push((patch_pos, target, false));
            }
            Instruction::Loop(offset) => {
                code.push(CODE_LOOP);
                let patch_pos = code.len();
                emit_u16(&mut code, 0); // placeholder
                                        // Target = current instruction index + 1 - offset
                let target = (i + 1).wrapping_sub(offset as usize);
                jump_patches.push((patch_pos, target, true));
            }
            Instruction::JumpIf(offset) => {
                code.push(CODE_JUMP_IF);
                let patch_pos = code.len();
                emit_u16(&mut code, 0); // placeholder
                let target = i + 1 + offset as usize;
                jump_patches.push((patch_pos, target, false));
                stack_depth -= 1;
            }
            Instruction::And(offset) => {
                code.push(CODE_AND);
                let patch_pos = code.len();
                emit_u16(&mut code, 0); // placeholder
                let target = i + 1 + offset as usize;
                jump_patches.push((patch_pos, target, false));
                // stack depth unchanged (short-circuit keeps the value)
            }
            Instruction::Or(offset) => {
                code.push(CODE_OR);
                let patch_pos = code.len();
                emit_u16(&mut code, 0); // placeholder
                let target = i + 1 + offset as usize;
                jump_patches.push((patch_pos, target, false));
            }

            // ── Control flow ────────────────────────────────────────
            Instruction::CloseUpvalue => {
                code.push(CODE_CLOSE_UPVALUE);
            }
            Instruction::Return => {
                code.push(CODE_RETURN);
                // Stack depth resets on return (handled by caller context).
            }

            // ── Closures ────────────────────────────────────────────
            Instruction::Closure(idx) => {
                code.push(CODE_CLOSURE);
                emit_u16(&mut code, idx);
                stack_depth += 1;

                // Inline upvalue capture bytes after the closure opcode.
                // Look up the function in the constant pool.
                if let Some(fn_obj) = get_function_from_constant(constants, idx, function_pool) {
                    for capture in &fn_obj.upvalue_captures {
                        match capture {
                            UpvalueCapture::Local(slot) => {
                                code.push(1); // isLocal = true
                                code.push(*slot);
                            }
                            UpvalueCapture::Upvalue(idx) => {
                                code.push(0); // isLocal = false
                                code.push(*idx);
                            }
                        }
                    }
                    // Recursively serialize the nested function (pass same table).
                    let serialized = serialize(&fn_obj, function_pool, line_table);
                    nested_functions.push((idx, serialized, fn_obj));
                }
            }

            // ── Objects ─────────────────────────────────────────────
            Instruction::Construct => {
                code.push(CODE_CONSTRUCT);
            }
            Instruction::ForeignConstruct => {
                code.push(CODE_FOREIGN_CONSTRUCT);
            }
            Instruction::Class(num_fields) => {
                code.push(CODE_CLASS);
                code.push(num_fields);
                // pops name + superclass, pushes class → net -1
                stack_depth -= 1;
            }
            Instruction::ForeignClass => {
                code.push(CODE_FOREIGN_CLASS);
                stack_depth -= 1;
            }
            Instruction::MethodInstance(sym) => {
                code.push(CODE_METHOD_INSTANCE);
                emit_u16(&mut code, sym);
                stack_depth -= 1; // pops closure, class stays
            }
            Instruction::MethodStatic(sym) => {
                code.push(CODE_METHOD_STATIC);
                emit_u16(&mut code, sym);
                stack_depth -= 1;
            }

            // ── Modules ─────────────────────────────────────────────
            Instruction::ImportModule(idx) => {
                code.push(CODE_IMPORT_MODULE);
                emit_u16(&mut code, idx);
                stack_depth += 1;
            }
            Instruction::ImportVariable(idx) => {
                code.push(CODE_IMPORT_VARIABLE);
                emit_u16(&mut code, idx);
                // pops module name, pushes variable → net 0
            }
            Instruction::EndModule => {
                code.push(CODE_END_MODULE);
            }
            Instruction::SetClassAttributes => {
                code.push(CODE_END_CLASS);
                stack_depth -= 2; // pops class + attributes
            }
        }

        // Track max stack depth.
        max_slots = max_slots.max(stack_depth);
    }

    // Record the end offset for the last instruction's target calculation.
    offset_map.push(code.len());

    // Second pass: patch jump offsets.
    for (patch_pos, target_instr, is_backward) in &jump_patches {
        let target_byte = if *target_instr < offset_map.len() {
            offset_map[*target_instr]
        } else {
            // Target is past the end — use the final offset.
            *offset_map.last().unwrap()
        };

        let offset = if *is_backward {
            // Loop: offset = (byte position after the jump instruction) - target_byte
            let after_jump = patch_pos + 2;
            (after_jump - target_byte) as u16
        } else {
            // Forward jump: offset = target_byte - (byte position after the jump instruction)
            let after_jump = patch_pos + 2;
            (target_byte - after_jump) as u16
        };

        code[*patch_pos] = (offset >> 8) as u8;
        code[*patch_pos + 1] = (offset & 0xFF) as u8;
    }

    // The C VM requires every function's bytecode to end with CODE_END.
    // `wrenBindMethodCode()` uses CODE_END as its loop terminator, so
    // omitting it causes the VM to read past the end of the code buffer.
    if code.last() != Some(&CODE_END) {
        code.push(CODE_END);
    }

    // Map every bytecode byte to the source line of the instruction that
    // produced it. Bytes past the last instruction (e.g. CODE_END) inherit
    // the last instruction's line.
    //
    // `offset_map` has `instructions.len() + 1` entries (the sentinel at
    // index `instructions.len()` holds the pre-END code length). We use
    // `code.len()` for the final instruction's end so that CODE_END and any
    // other trailing bytes get the same line as the last instruction.
    let mut source_lines = vec![0i32; code.len()];
    for i in 0..instructions.len() {
        let start = offset_map[i];
        let end = if i + 1 < instructions.len() {
            offset_map[i + 1]
        } else {
            code.len() // last instruction covers trailing bytes (CODE_END, etc.)
        };
        let line = function
            .source_spans
            .get(i)
            .map_or(0, |span| line_table.line_at(span.start));
        for byte in &mut source_lines[start..end] {
            *byte = line;
        }
    }

    // Remap each local's live range from instruction indices to byte offsets.
    // `offset_map[i]` is the byte offset of instruction i; it carries a trailing
    // sentinel == code length, so an `end` of `instructions.len()` maps correctly.
    let debug_locals = function
        .debug_locals
        .iter()
        .map(|dl| crate::compiler::types::DebugLocal {
            name: dl.name.clone(),
            slot: dl.slot,
            start: offset_map.get(dl.start as usize).copied().unwrap_or(0) as u32,
            end: offset_map
                .get(dl.end as usize)
                .copied()
                .unwrap_or(code.len()) as u32,
        })
        .collect();

    SerializedFunction {
        code,
        // +1 because the C VM's maxSlots includes slot 0 (receiver),
        // which stack_depth doesn't count.
        max_slots: (max_slots + 1).max(1),
        nested_functions,
        source_lines,
        debug_locals,
    }
}

// ── Helpers ────────────────────────────────────────────────────────────

/// Emit `CODE_LOAD_LOCAL_0..8` (specialized, no operand) or
/// `CODE_LOAD_LOCAL` + byte (general).
#[inline]
fn emit_load_local(code: &mut Vec<u8>, slot: u8) {
    if slot <= 8 {
        code.push(CODE_LOAD_LOCAL_0 + slot);
    } else {
        code.push(CODE_LOAD_LOCAL);
        code.push(slot);
    }
}

/// Emit a big-endian u16.
#[inline]
fn emit_u16(code: &mut Vec<u8>, val: u16) {
    code.push((val >> 8) as u8);
    code.push((val & 0xFF) as u8);
}

/// Extract an `ObjFunction` from a Rust constant pool at the given index.
///
/// Returns a clone of the function.
fn get_function_from_constant(
    constants: &[Value],
    idx: u16,
    function_pool: &FunctionPool,
) -> Option<ObjFunction> {
    constants.get(idx as usize).and_then(|val| {
        if let Value::Function(fn_id) = val {
            return Some(function_pool.get(*fn_id).clone());
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wren_syntax::span::Span;

    #[test]
    fn line_table_maps_offsets_to_1based_lines() {
        // "a\nbb\nccc": bytes a(0) \n(1) b(2) b(3) \n(4) c(5) c(6) c(7)
        let table = LineTable::new("a\nbb\nccc");
        assert_eq!(table.line_at(0), 1); // 'a'
        assert_eq!(table.line_at(1), 1); // '\n' belongs to line 1
        assert_eq!(table.line_at(2), 2); // first 'b'
        assert_eq!(table.line_at(5), 3); // first 'c'
        assert_eq!(LineTable::empty().line_at(3), 0); // no-source path → 0
    }

    #[test]
    fn source_lines_map_each_byte_to_its_instruction_line() {
        let function_pool = FunctionPool::new();
        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions: vec![Instruction::Null, Instruction::Return],
            constants: vec![],
            name: None,
            source_spans: vec![Span::point(0), Span::point(2)],
            debug_locals: vec![],
        };
        // "a\nb\nc": line starts at offsets 0, 2, 4.
        let table = LineTable::new("a\nb\nc");
        let result = serialize(&function, &function_pool, &table);
        // [Null, Return] -> [CODE_NULL, CODE_RETURN, CODE_END]; offset_map = [0, 1, 2]
        // (one start offset per instruction plus a trailing sentinel == code len).
        assert_eq!(result.code.len(), result.source_lines.len());
        assert_eq!(result.source_lines, vec![1, 2, 2]);
    }

    #[test]
    fn test_emit_load_local_specialized() {
        let mut code = Vec::new();
        emit_load_local(&mut code, 0);
        assert_eq!(code, vec![CODE_LOAD_LOCAL_0]);

        let mut code = Vec::new();
        emit_load_local(&mut code, 8);
        assert_eq!(code, vec![CODE_LOAD_LOCAL_0 + 8]);
    }

    #[test]
    fn test_emit_load_local_general() {
        let mut code = Vec::new();
        emit_load_local(&mut code, 9);
        assert_eq!(code, vec![CODE_LOAD_LOCAL, 9]);
    }

    #[test]
    fn test_emit_u16() {
        let mut code = Vec::new();
        emit_u16(&mut code, 0x1234);
        assert_eq!(code, vec![0x12, 0x34]);
    }

    #[test]
    fn test_simple_sequence() {
        let function_pool = FunctionPool::new();
        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions: vec![Instruction::Null, Instruction::Return],
            constants: vec![],
            name: None,
            source_spans: vec![],
            debug_locals: vec![],
        };

        let result = serialize(&function, &function_pool, &LineTable::empty());
        assert_eq!(result.code, vec![CODE_NULL, CODE_RETURN, CODE_END]);
        assert_eq!(result.max_slots, 2); // 1 (peak stack_depth) + 1 (receiver slot 0)
    }

    #[test]
    fn debug_locals_remap_to_byte_offsets() {
        use crate::compiler::types::DebugLocal;
        let function_pool = FunctionPool::new();
        let function = ObjFunction {
            arity: 0,
            upvalue_count: 0,
            upvalue_captures: vec![],
            instructions: vec![Instruction::Null, Instruction::Null, Instruction::Return],
            constants: vec![],
            name: None,
            source_spans: vec![],
            // Local lives across instructions 1..=2 (instruction-index space).
            debug_locals: vec![DebugLocal {
                name: "x".into(),
                slot: 1,
                start: 1,
                end: 3,
            }],
        };
        let table = LineTable::empty();
        let result = serialize(&function, &function_pool, &table);
        // [Null, Null, Return] -> [CODE_NULL, CODE_NULL, CODE_RETURN, CODE_END];
        // offset_map = [0, 1, 2, 3 (sentinel)]. start=instr 1 -> byte 1; end=instr 3 -> byte 3.
        assert_eq!(result.debug_locals.len(), 1);
        assert_eq!(result.debug_locals[0].name, "x");
        assert_eq!(result.debug_locals[0].slot, 1);
        assert_eq!(result.debug_locals[0].start, 1);
        assert_eq!(result.debug_locals[0].end, 3);
    }
}
