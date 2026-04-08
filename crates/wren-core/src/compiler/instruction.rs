//! Instruction definitions
//!
//! This module defines the instructions used by the Wren VM.
//! The VM uses a stack-based interpreter with 69 instructions.
//!
//! Each instruction may have 0-2 operands encoded as bytes following the opcode.
//! Some instructions use a 16-bit operand (two bytes).

use strum::Display;

/// Represents all possible VM instructions. Each opcode includes its operands
/// as arguments. Each opcode documents its:
/// - Stack effect: `[before] -> [after]`
///
/// The discriminant ordering matches the C implementation for performance (cache locality).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display)]
#[strum(serialize_all = "SCREAMING_SNAKE_CASE")]
pub enum Instruction {
    /// Load a local variable onto the stack
    ///
    /// Stack: `[] -> [value]`
    LoadLocal(u8),

    /// Load an upvalue (captured variable) onto the stack
    ///
    /// Stack: `[] -> [value]`
    LoadUpvalue(u8),

    /// Load a module-level variable onto the stack
    ///
    /// Stack: `[] -> [value]`
    LoadModuleVar(u16),

    /// Load a field from 'this' instance
    ///
    /// Stack: `[] -> [value]`
    LoadFieldThis(u8),

    /// Load a field from an instance on the stack
    ///
    /// Stack: `[instance] -> [value]`
    LoadField(u8),

    /// Pop value from stack and store in local variable
    ///
    /// Stack: `[value] -> []`
    StoreLocal(u8),

    /// Pop value from stack and store in upvalue
    ///
    /// Stack: `[value] -> []`
    StoreUpvalue(u8),

    /// Pop value from stack and store in module variable
    ///
    /// Stack: `[value] -> []`
    StoreModuleVar(u16),

    /// Pop value and instance, store value in field
    ///
    /// Stack: `[instance, value] -> [value]`
    StoreFieldThis(u8),

    /// Pop value and instance, store value in field
    ///
    /// Stack: `[instance, value] -> [value]`
    StoreField(u8),

    /// Load a constant onto the stack
    ///
    /// Stack: `[] -> [value]`
    Constant(u16),

    /// Duplicate the top value on the stack
    ///
    /// Stack: `[value] -> [value, value]`
    Dup,

    /// Load null onto the stack
    ///
    /// Stack: `[] -> [null]`
    Null,

    /// Load false onto the stack
    ///
    /// Stack: `[] -> [false]`
    False,

    /// Load true onto the stack
    ///
    /// Stack: `[] -> [true]`
    True,

    /// Call a method with 0 arguments
    ///
    /// Stack: `[receiver] -> [result]`
    Call0(u16),

    /// Call a method with 1 argument
    ///
    /// Stack: `[receiver, arg1] -> [result]`
    Call1(u16),

    /// Call a method with 2 arguments
    ///
    /// Stack: `[receiver, arg1, arg2] -> [result]`
    Call2(u16),

    /// Call a method with 3 arguments
    ///
    /// Stack: `[receiver, arg1, arg2, arg3] -> [result]`
    Call3(u16),

    /// Call a method with 4 arguments
    ///
    /// Stack: `[receiver, arg1, arg2, arg3, arg4] -> [result]`
    Call4(u16),

    /// Call a method with 5 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg5] -> [result]`
    Call5(u16),

    /// Call a method with 6 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg6] -> [result]`
    Call6(u16),

    /// Call a method with 7 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg7] -> [result]`
    Call7(u16),

    /// Call a method with 8 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg8] -> [result]`
    Call8(u16),

    /// Call a method with 9 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg9] -> [result]`
    Call9(u16),

    /// Call a method with 10 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg10] -> [result]`
    Call10(u16),

    /// Call a method with 11 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg11] -> [result]`
    Call11(u16),

    /// Call a method with 12 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg12] -> [result]`
    Call12(u16),

    /// Call a method with 13 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg13] -> [result]`
    Call13(u16),

    /// Call a method with 14 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg14] -> [result]`
    Call14(u16),

    /// Call a method with 15 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg15] -> [result]`
    Call15(u16),

    /// Call a method with 16 arguments
    ///
    /// Stack: `[receiver, arg1, ..., arg16] -> [result]`
    Call16(u16),

    /// Call a superclass method with 0 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver] -> [result]`
    Super0(u16, u16),

    /// Call a superclass method with 1 argument
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1] -> [result]`
    Super1(u16, u16),

    /// Call a superclass method with 2 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, arg2] -> [result]`
    Super2(u16, u16),

    /// Call a superclass method with 3 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, arg2, arg3] -> [result]`
    Super3(u16, u16),

    /// Call a superclass method with 4 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, arg2, arg3, arg4] -> [result]`
    Super4(u16, u16),

    /// Call a superclass method with 5 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg5] -> [result]`
    Super5(u16, u16),

    /// Call a superclass method with 6 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg6] -> [result]`
    Super6(u16, u16),

    /// Call a superclass method with 7 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg7] -> [result]`
    Super7(u16, u16),

    /// Call a superclass method with 8 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg8] -> [result]`
    Super8(u16, u16),

    /// Call a superclass method with 9 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg9] -> [result]`
    Super9(u16, u16),

    /// Call a superclass method with 10 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg10] -> [result]`
    Super10(u16, u16),

    /// Call a superclass method with 11 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg11] -> [result]`
    Super11(u16, u16),

    /// Call a superclass method with 12 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg12] -> [result]`
    Super12(u16, u16),

    /// Call a superclass method with 13 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg13] -> [result]`
    Super13(u16, u16),

    /// Call a superclass method with 14 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg14] -> [result]`
    Super14(u16, u16),

    /// Call a superclass method with 15 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg15] -> [result]`
    Super15(u16, u16),

    /// Call a superclass method with 16 arguments
    ///
    /// Args: (method_symbol, superclass_constant)
    /// Stack: `[receiver, arg1, ..., arg16] -> [result]`
    Super16(u16, u16),

    /// Unconditional jump forward
    ///
    /// Stack: `[] -> []`
    Jump(u16),

    /// Jump backward (for loops)
    ///
    /// Stack: `[] -> []`
    Loop(u16),

    /// Conditional jump - jump if top of stack is false or null
    ///
    /// Stack: `[condition] -> []`
    JumpIf(u16),

    /// Logical AND - short-circuit evaluation
    ///
    /// Stack: `[left] -> [result]`
    And(u16),

    /// Logical OR - short-circuit evaluation
    ///
    /// Stack: `[left] -> [result]`
    Or(u16),

    /// Close upvalue - move local variable to heap when going out of scope
    ///
    /// Stack: `[] -> []`
    CloseUpvalue,

    /// Return from function/method
    ///
    /// Stack: `[return_value] -> []`
    Return,

    /// Create a closure from a function
    ///
    /// Args: (constant_index)
    /// Stack: `[] -> [closure]`
    Closure(u16),

    /// Construct a new instance
    ///
    /// Stack: `[class] -> [instance]`
    Construct,

    /// Construct a foreign instance
    ///
    /// Stack: `[class] -> [instance]`
    ForeignConstruct,

    /// Define a class
    ///
    /// Stack: `[name, superclass] -> [class]`
    Class(u8),

    /// Define a foreign class
    ///
    /// Stack: `[name, superclass] -> [class]`
    ForeignClass,

    /// Define an instance method
    ///
    /// Stack: `[class, closure] -> [class]`
    MethodInstance(u16),

    /// Define a static method
    ///
    /// Stack: `[class, closure] -> [class]`
    MethodStatic(u16),

    /// Import a module
    ///
    /// Stack: `[] -> [module]`
    ImportModule(u16),

    /// Import a variable from a module
    ///
    /// Stack: `[module] -> [value]`
    ImportVariable(u16),

    /// End module definition
    ///
    /// Stack: `[] -> []`
    EndModule,

    /// Pop value from stack
    ///
    /// Stack: `[value] -> []`
    Pop,

    /// Set class attributes
    ///
    /// Stack: `[class, attributes] -> []`
    SetClassAttributes,

    /// End marker (not a real instruction)
    ///
    /// Used to mark the end of the opcode list
    End,

    // ==================================================================
    // Superinstructions — fused pairs emitted by the optimizer.
    // None of these increase sizeof(Instruction) because the largest
    // payload (u8, u16 = 3 bytes) fits within the existing Super(u16,u16)
    // = 4-byte envelope.
    // ==================================================================
    /// Fused `Null` + `Return`.
    ///
    /// Every void method body and implicit block return emits this pair.
    /// Stack: `[] -> []` (pushes null, then returns it)
    NullReturn,

    /// Fused `LoadLocal(slot)` + `Call0(symbol)`.
    ///
    /// Getter/accessor call on a local: `obj.name`.
    /// Stack: `[] -> [result]`
    LoadLocalCall0(u8, u16),

    /// Fused `LoadLocal(slot)` + `Call1(symbol)`.
    ///
    /// Single-arg method call on a local: `a + b`, `list.add(x)`.
    /// Stack: `[arg] -> [result]`
    LoadLocalCall1(u8, u16),

    /// Fused `LoadLocal(slot)` + `Call2(symbol)`.
    ///
    /// Two-arg method call on a local: `map[key] = val`.
    /// Stack: `[arg1, arg2] -> [result]`
    LoadLocalCall2(u8, u16),

    /// Fused `LoadLocal(0)` (this) + `LoadFieldThis(field)`.
    ///
    /// Loading a field from `this` inside a method — the most common
    /// field-access pattern.
    /// Stack: `[] -> [value]`
    LoadThisFieldThis(u8),

    /// Fused `StoreFieldThis(field)` + `Pop`.
    ///
    /// Setter-as-statement: store to a field then discard the value.
    /// Stack: `[instance, value] -> []`
    StoreFieldThisPop(u8),

    /// Fused `LoadFieldThis(field)` + `Return`.
    ///
    /// Getter method that just returns a field.
    /// Stack: `[] -> []` (loads field, then returns it)
    LoadFieldThisReturn(u8),

    // ==================================================================
    // Numeric fast-path instructions — inline arithmetic for the common
    // case where both operands are Num.  The u16 payload is the method
    // symbol for the fallback Call1 dispatch when either operand is NOT
    // a number (e.g. operator overloading on a user class).
    // ==================================================================
    /// Inline `a + b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    AddNumFallback(u16),

    /// Inline `a - b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    SubNumFallback(u16),

    /// Inline `a * b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    MulNumFallback(u16),

    /// Inline `a / b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    DivNumFallback(u16),

    /// Inline `a < b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    LtNumFallback(u16),

    /// Inline `a > b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    GtNumFallback(u16),

    /// Inline `a <= b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    LteNumFallback(u16),

    /// Inline `a >= b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    GteNumFallback(u16),

    /// Inline `a % b` for numbers, fallback to `Call1(symbol)`.
    /// Stack: `[a, b] -> [result]`
    ModNumFallback(u16),
}

impl Instruction {
    /// Return the argument count (arity) for a `Call0`–`Call16` or `Super0`–`Super16` instruction.
    ///
    /// # Panics
    /// Panics if `self` is not a Call or Super variant.
    #[inline]
    pub fn call_arity(self) -> usize {
        match self {
            Self::Call0(_) | Self::Super0(_, _) => 0,
            Self::Call1(_)
            | Self::Super1(_, _)
            | Self::AddNumFallback(_)
            | Self::SubNumFallback(_)
            | Self::MulNumFallback(_)
            | Self::DivNumFallback(_)
            | Self::LtNumFallback(_)
            | Self::GtNumFallback(_)
            | Self::LteNumFallback(_)
            | Self::GteNumFallback(_)
            | Self::ModNumFallback(_) => 1,
            Self::Call2(_) | Self::Super2(_, _) => 2,
            Self::Call3(_) | Self::Super3(_, _) => 3,
            Self::Call4(_) | Self::Super4(_, _) => 4,
            Self::Call5(_) | Self::Super5(_, _) => 5,
            Self::Call6(_) | Self::Super6(_, _) => 6,
            Self::Call7(_) | Self::Super7(_, _) => 7,
            Self::Call8(_) | Self::Super8(_, _) => 8,
            Self::Call9(_) | Self::Super9(_, _) => 9,
            Self::Call10(_) | Self::Super10(_, _) => 10,
            Self::Call11(_) | Self::Super11(_, _) => 11,
            Self::Call12(_) | Self::Super12(_, _) => 12,
            Self::Call13(_) | Self::Super13(_, _) => 13,
            Self::Call14(_) | Self::Super14(_, _) => 14,
            Self::Call15(_) | Self::Super15(_, _) => 15,
            Self::Call16(_) | Self::Super16(_, _) => 16,
            _ => unreachable!("call_arity called on non-Call/Super instruction"),
        }
    }

    /// Return `(arity, symbol, superclass_constant_index)` for a `Super0`–`Super16` instruction.
    ///
    /// # Panics
    /// Panics if `self` is not a Super variant.
    #[inline]
    pub fn super_data(self) -> (usize, u16, u16) {
        match self {
            Self::Super0(sym, ci) => (0, sym, ci),
            Self::Super1(sym, ci) => (1, sym, ci),
            Self::Super2(sym, ci) => (2, sym, ci),
            Self::Super3(sym, ci) => (3, sym, ci),
            Self::Super4(sym, ci) => (4, sym, ci),
            Self::Super5(sym, ci) => (5, sym, ci),
            Self::Super6(sym, ci) => (6, sym, ci),
            Self::Super7(sym, ci) => (7, sym, ci),
            Self::Super8(sym, ci) => (8, sym, ci),
            Self::Super9(sym, ci) => (9, sym, ci),
            Self::Super10(sym, ci) => (10, sym, ci),
            Self::Super11(sym, ci) => (11, sym, ci),
            Self::Super12(sym, ci) => (12, sym, ci),
            Self::Super13(sym, ci) => (13, sym, ci),
            Self::Super14(sym, ci) => (14, sym, ci),
            Self::Super15(sym, ci) => (15, sym, ci),
            Self::Super16(sym, ci) => (16, sym, ci),
            _ => unreachable!("super_data called on non-Super instruction"),
        }
    }
}
