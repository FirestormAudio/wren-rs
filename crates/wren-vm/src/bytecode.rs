//! The instructions that the interpreter runs.
//!
//! The compiler's instructions push and pop values, but how many values are on
//! the stack is known for each of them. The loader therefore gives every value a
//! fixed slot in the frame of its function, and the instructions here name the
//! slots they read and write.

/// An instruction: the opcode, the operands `a`, `b` and `c` of 8 bits, and `d`
/// of 32 bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Word(pub(crate) u64);

impl Word {
    pub(crate) fn new(op: u8, a: u8, b: u8, c: u8, d: u32) -> Self {
        Self(u64::from(u32::from_le_bytes([op, a, b, c])) | u64::from(d) << 32)
    }

    #[inline(always)]
    pub(crate) fn op(self) -> u8 {
        self.0 as u8
    }

    #[inline(always)]
    pub(crate) fn a(self) -> u8 {
        (self.0 >> 8) as u8
    }

    #[inline(always)]
    pub(crate) fn b(self) -> u8 {
        (self.0 >> 16) as u8
    }

    #[inline(always)]
    pub(crate) fn c(self) -> u8 {
        (self.0 >> 24) as u8
    }

    #[inline(always)]
    pub(crate) fn d(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// `d` as a number. See [`immediate`].
    #[inline(always)]
    pub(crate) fn number(self) -> f64 {
        f64::from(f32::from_bits(self.d()))
    }

    /// Where to continue, if `d` is a distance and `ip` the next instruction.
    #[inline(always)]
    pub(crate) fn target(self, ip: usize) -> usize {
        ip.wrapping_add(self.d() as i32 as usize)
    }

    pub(crate) fn with_a(self, a: u8) -> Self {
        Self::new(self.op(), a, self.b(), self.c(), self.d())
    }

    pub(crate) fn with_c(self, c: u8) -> Self {
        Self::new(self.op(), self.a(), self.b(), c, self.d())
    }

    pub(crate) fn with_d(self, d: u32) -> Self {
        Self::new(self.op(), self.a(), self.b(), self.c(), d)
    }

    /// How many words the instruction takes.
    pub(crate) fn size(self) -> usize {
        match self.op() {
            op::SUPER | op::CALL_FAR => 2,
            _ => 1,
        }
    }
}

/// The operand `d` for a number, if it can represent it exactly.
pub(crate) fn immediate(number: f64) -> Option<u32> {
    let short = number as f32;
    (f64::from(short) == number).then(|| short.to_bits())
}

/// The `constant` of a [`op::CALL_FAR`] that is not a superclass call.
pub(crate) const NO_CONSTANT: u32 = u32::MAX;

/// Opcodes. In their descriptions, `a`, `b` and `c` are the slots with these
/// numbers.
pub(crate) mod op {
    macro_rules! opcodes {
        ($($(#[$meta:meta])* $name:ident)*) => {
            #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
            #[repr(u8)]
            enum Number { $($name),* }
            $($(#[$meta])* pub(crate) const $name: u8 = Number::$name as u8;)*
        };
    }

    opcodes! {
        /// `a = b`
        MOVE
        /// `a = constants[d]`
        CONSTANT
        /// `a = globals[d]`
        GLOBAL
        /// `globals[d] = a`
        SET_GLOBAL
        /// `a = upvalues[number b]`
        UPVALUE
        /// `upvalues[number b] = a`
        SET_UPVALUE
        /// `a = b.fields[number c]`
        FIELD
        /// `a.fields[number c] = b`
        SET_FIELD
        /// `a = slot d`, which may be outside of the window.
        LOAD_FAR
        /// `slot d = a`, which may be outside of the window.
        STORE_FAR
        /// Make room for `d` slots.
        RESERVE

        /// Continue `d` instructions further.
        JUMP
        /// Like `JUMP`, but backwards.
        LOOP
        JUMP_IF_FALSE
        JUMP_IF_TRUE

        // Operators. If the operands aren't what the instruction is made for, it
        // calls the method like `CALL` with the receiver in `a`.
        //
        // Arithmetic has a slot for its result, which can be different from the one
        // in which a call returns it. A `MOVE` for that case then follows, which is
        // skipped otherwise.
        /// `slot d = b + c`
        ADD
        SUBTRACT
        MULTIPLY
        DIVIDE
        /// `c = b + number d`
        ADD_NUMBER
        SUBTRACT_NUMBER
        MULTIPLY_NUMBER
        DIVIDE_NUMBER
        /// `a = b % c`
        REMAINDER
        /// `a = b < c`
        LESS
        GREATER
        LESS_EQUAL
        GREATER_EQUAL
        EQUAL
        NOT_EQUAL
        /// `a = b < number d`
        LESS_NUMBER
        GREATER_NUMBER
        LESS_EQUAL_NUMBER
        GREATER_EQUAL_NUMBER
        EQUAL_NUMBER
        NOT_EQUAL_NUMBER
        // These are followed by a `JUMP_IF_FALSE` for `a`. They do what it would
        // do without setting `a`, unless they call the method.
        JUMP_LESS
        JUMP_GREATER
        JUMP_LESS_EQUAL
        JUMP_GREATER_EQUAL
        JUMP_EQUAL
        JUMP_NOT_EQUAL
        JUMP_LESS_NUMBER
        JUMP_GREATER_NUMBER
        JUMP_LESS_EQUAL_NUMBER
        JUMP_GREATER_EQUAL_NUMBER
        JUMP_EQUAL_NUMBER
        JUMP_NOT_EQUAL_NUMBER
        /// `a = !b`
        NOT
        /// `a = -b`
        NEGATE
        /// `a = b[c]`
        SUBSCRIPT
        /// `a = (b[c] = slot d)`
        SET_SUBSCRIPT
        /// `c = b.iterate(c)`. Followed by `c = a` and `JUMP_IF_FALSE a`, which
        /// are skipped if there is another element.
        ITERATE
        /// `a = b.iteratorValue(c)`
        ITERATOR_VALUE

        /// Call the method with symbol `d`. The receiver is in `a`, followed by
        /// `b` arguments. The result replaces the receiver.
        CALL
        /// Like `CALL`, but looks for the method in the class in
        /// `constants[d of the next word]`.
        SUPER
        /// Call a method with `b` arguments, where the receiver is in slot `d`,
        /// which may be outside of the window. The next word has the symbol in
        /// `b` and `c`, and in `d` the constant as for `SUPER`, or
        /// [`super::NO_CONSTANT`].
        CALL_FAR
        RETURN

        /// `a = a new closure of function d`
        CLOSURE
        /// A `CLOSURE` that becomes a method.
        METHOD_CLOSURE
        /// Close the upvalues from slot `d` on.
        CLOSE_UPVALUES
        /// `a = a new class` with name `a`, superclass `a + 1`, and `b` fields. It is
        /// a foreign class if `c` is 1.
        CLASS
        /// Add method `a` with symbol `d` to class `a + 1`, or to its metaclass
        /// if `b` is 1.
        METHOD
        /// Set the attributes of class `a + 1` to `a`.
        ATTRIBUTES
        /// Replace the class in slot 0 with a new instance of it.
        CONSTRUCT
        /// Like `CONSTRUCT` for a foreign class. The constructor has `b` arguments.
        CONSTRUCT_FOREIGN
        /// Call foreign method number `d` with the receiver in slot 0 and `b`
        /// arguments after it. The result replaces the receiver.
        FOREIGN

        /// Import the module whose name is in slot `d`, which may be outside of the
        /// window. The slots from there on can be overwritten.
        IMPORT
        /// `a = the variable named constants[d]` of the module that was imported last.
        IMPORT_VARIABLE
        /// The module with index `d` is now the one that was imported last.
        END_MODULE
    }
}
