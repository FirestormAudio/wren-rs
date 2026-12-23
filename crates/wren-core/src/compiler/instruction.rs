//! Instruction definitions
//!
//! The instructions the compiler emits. They correspond one to one to the C
//! VM's opcodes, except that the opcodes specialized by argument count or local
//! slot are chosen by the serializer.

use strum::Display;

/// A VM instruction and its operands. Each documents its effect on the stack
/// as `[before] -> [after]`.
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

    /// Store the top of the stack in a local variable, leaving it there
    ///
    /// Stack: `[value] -> [value]`
    StoreLocal(u8),

    /// Store the top of the stack in an upvalue, leaving it there
    ///
    /// Stack: `[value] -> [value]`
    StoreUpvalue(u8),

    /// Store the top of the stack in a module variable, leaving it there
    ///
    /// Stack: `[value] -> [value]`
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

    /// Call a method. Args: (argument count, method symbol)
    ///
    /// Stack: `[receiver, args...] -> [result]`
    Call(u8, u16),

    /// Call a superclass method. Args: (argument count, method symbol,
    /// superclass constant). The VM stores the superclass in that constant when
    /// it binds the method.
    ///
    /// Stack: `[receiver, args...] -> [result]`
    Super(u8, u16, u16),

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
}
