//! The code of one function while it is being compiled.

use alloc::string::String;
use alloc::vec::Vec;
use hashbrown::HashMap;

use wren_syntax::span::Span;

use super::types::DebugLocal;
use super::Instruction;
use crate::function::{ObjFunction, UpvalueCapture};
use crate::value::Value;

/// The furthest a jump can go: its operand is 16 bits wide.
const MAX_JUMP: usize = 0xffff;

/// The most constants a function can have, as their indices are 16 bits wide.
const MAX_CONSTANTS: usize = 0x10000;

/// A jump whose target is not known yet.
#[derive(Debug, Clone, Copy)]
#[must_use]
pub(crate) struct Jump {
    /// Index of the instruction.
    index: usize,
    /// Byte offset just after it.
    end: usize,
}

/// A position that a loop can jump back to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Label {
    index: usize,
    offset: usize,
}

/// Constants that can be shared, by value.
#[derive(PartialEq, Eq, Hash)]
enum ConstantKey {
    Null,
    True,
    False,
    Number(u64),
    String(u32),
}

fn last_character(span: Span) -> Span {
    if span.is_empty() {
        return span;
    }
    Span::new(span.end - 1, span.end)
}

/// Collects the instructions and constants of a function.
///
/// It also tracks two things the VM needs to be right. The size of the encoded
/// instructions determines which jumps are possible. The number of stack slots
/// decides how much stack the VM reserves for a call, and it does not check for
/// overflow afterwards.
pub(crate) struct Code {
    pub(crate) instructions: Vec<Instruction>,
    pub(crate) spans: Vec<Span>,
    pub(crate) constants: Vec<Value>,
    constant_indices: HashMap<ConstantKey, u16>,
    /// Debug info of the locals whose scope has ended.
    pub(crate) debug_locals: Vec<DebugLocal>,
    /// Names of the upvalues, for debug info.
    pub(crate) debug_upvalues: Vec<String>,
    /// Locals still in scope: (name, slot, index of the first instruction).
    pub(crate) open_locals: Vec<(String, u8, u32)>,
    /// Encoded size in bytes of `instructions`.
    size: usize,
    /// Slots in use after the last instruction. Slot 0 is the receiver.
    slots: i32,
    max_slots: i32,
}

impl Default for Code {
    fn default() -> Self {
        Self {
            instructions: Vec::new(),
            spans: Vec::new(),
            constants: Vec::new(),
            constant_indices: HashMap::new(),
            debug_locals: Vec::new(),
            debug_upvalues: Vec::new(),
            open_locals: Vec::new(),
            size: 0,
            slots: 1,
            max_slots: 1,
        }
    }
}

impl Code {
    /// Index of the next instruction.
    pub(crate) fn len(&self) -> usize {
        self.instructions.len()
    }

    pub(crate) fn push(&mut self, instruction: Instruction, span: Span) {
        self.push_untracked(instruction, span);
        self.slots += instruction.stack_effect();
        self.max_slots = self.max_slots.max(self.slots);
    }

    /// Add an instruction that does not affect the code after it. That is the
    /// case for the pops before a `break`: the code after the `break` runs with
    /// the locals still on the stack.
    pub(crate) fn push_untracked(&mut self, instruction: Instruction, span: Span) {
        self.instructions.push(instruction);
        // Upstream associates code with the token that was read last.
        self.spans.push(last_character(span));
        self.size += instruction.size();
    }

    /// Add a `Closure` instruction for a function with these captures, which are
    /// encoded after it.
    pub(crate) fn push_closure(&mut self, constant: u16, captures: usize, span: Span) {
        self.push(Instruction::Closure(constant), span);
        self.size += 2 * captures;
    }

    /// Add a forward jump, to be completed by [`patch_jump`](Self::patch_jump).
    pub(crate) fn push_jump(&mut self, instruction: Instruction, span: Span) -> Jump {
        self.push(instruction, span);
        Jump {
            index: self.len() - 1,
            end: self.size,
        }
    }

    /// Make `jump` go to the next instruction. Returns false if it can't reach.
    #[must_use]
    pub(crate) fn patch_jump(&mut self, jump: Jump) -> bool {
        if self.size - jump.end > MAX_JUMP {
            return false;
        }
        // Every instruction takes at least a byte, so this fits as well.
        let distance = (self.len() - jump.index - 1) as u16;
        match &mut self.instructions[jump.index] {
            Instruction::Jump(target)
            | Instruction::JumpIf(target)
            | Instruction::And(target)
            | Instruction::Or(target) => *target = distance,
            other => unreachable!("{other:?} is not a forward jump"),
        }
        true
    }

    pub(crate) fn label(&self) -> Label {
        Label {
            index: self.len(),
            offset: self.size,
        }
    }

    /// Add a jump back to `label`. Returns false if it can't reach.
    #[must_use]
    pub(crate) fn push_loop(&mut self, label: Label, span: Span) -> bool {
        let distance = (self.len() + 1 - label.index) as u16;
        self.push(Instruction::Loop(distance), span);
        self.size - label.offset <= MAX_JUMP
    }

    /// Index of a constant with this value, or `None` if there are too many.
    /// Equal constants share an index, except functions.
    pub(crate) fn constant(&mut self, value: Value) -> Option<u16> {
        let key = match value {
            Value::Null => Some(ConstantKey::Null),
            Value::True => Some(ConstantKey::True),
            Value::False => Some(ConstantKey::False),
            Value::Number(number) => Some(ConstantKey::Number(number.to_bits())),
            Value::String(id) => Some(ConstantKey::String(id.index())),
            Value::Function(_) | Value::Undefined => None,
        };
        if let Some(&index) = key.as_ref().and_then(|key| self.constant_indices.get(key)) {
            return Some(index);
        }
        if self.constants.len() >= MAX_CONSTANTS {
            return None;
        }
        let index = self.constants.len() as u16;
        self.constants.push(value);
        if let Some(key) = key {
            self.constant_indices.insert(key, index);
        }
        Some(index)
    }

    /// End the scope of the locals that are still open.
    pub(crate) fn close_locals(&mut self) {
        let end = self.len() as u32;
        for (name, slot, start) in core::mem::take(&mut self.open_locals) {
            self.debug_locals.push(DebugLocal {
                name,
                slot,
                start,
                end,
            });
        }
    }

    pub(crate) fn into_function(
        self,
        name: String,
        arity: usize,
        upvalue_captures: Vec<UpvalueCapture>,
    ) -> ObjFunction {
        ObjFunction {
            arity,
            upvalue_captures,
            instructions: self.instructions,
            constants: self.constants,
            name,
            source_spans: self.spans,
            debug_locals: self.debug_locals,
            debug_upvalues: self.debug_upvalues,
            max_slots: self.max_slots,
            code_size: self.size,
        }
    }
}
