//! C Wren VM opcode constants.
//!
//! These mirror the `Code` enum from `ext/wren/src/vm/wren_opcodes.h`.
//! The values are the raw byte values used in the C VM's bytecode stream.

// The ordering here MUST match the C `Code` enum exactly.

pub const CODE_CONSTANT: u8 = 0;
pub const CODE_NULL: u8 = 1;
pub const CODE_FALSE: u8 = 2;
pub const CODE_TRUE: u8 = 3;

pub const CODE_LOAD_LOCAL_0: u8 = 4;
pub const CODE_LOAD_LOCAL_1: u8 = 5;
pub const CODE_LOAD_LOCAL_2: u8 = 6;
pub const CODE_LOAD_LOCAL_3: u8 = 7;
pub const CODE_LOAD_LOCAL_4: u8 = 8;
pub const CODE_LOAD_LOCAL_5: u8 = 9;
pub const CODE_LOAD_LOCAL_6: u8 = 10;
pub const CODE_LOAD_LOCAL_7: u8 = 11;
pub const CODE_LOAD_LOCAL_8: u8 = 12;

pub const CODE_LOAD_LOCAL: u8 = 13;
pub const CODE_STORE_LOCAL: u8 = 14;
pub const CODE_LOAD_UPVALUE: u8 = 15;
pub const CODE_STORE_UPVALUE: u8 = 16;
pub const CODE_LOAD_MODULE_VAR: u8 = 17;
pub const CODE_STORE_MODULE_VAR: u8 = 18;
pub const CODE_LOAD_FIELD_THIS: u8 = 19;
pub const CODE_STORE_FIELD_THIS: u8 = 20;
pub const CODE_LOAD_FIELD: u8 = 21;
pub const CODE_STORE_FIELD: u8 = 22;

pub const CODE_POP: u8 = 23;

pub const CODE_CALL_0: u8 = 24;
pub const CODE_CALL_1: u8 = 25;
pub const CODE_CALL_2: u8 = 26;
pub const CODE_CALL_3: u8 = 27;
pub const CODE_CALL_4: u8 = 28;
pub const CODE_CALL_5: u8 = 29;
pub const CODE_CALL_6: u8 = 30;
pub const CODE_CALL_7: u8 = 31;
pub const CODE_CALL_8: u8 = 32;
pub const CODE_CALL_9: u8 = 33;
pub const CODE_CALL_10: u8 = 34;
pub const CODE_CALL_11: u8 = 35;
pub const CODE_CALL_12: u8 = 36;
pub const CODE_CALL_13: u8 = 37;
pub const CODE_CALL_14: u8 = 38;
pub const CODE_CALL_15: u8 = 39;
pub const CODE_CALL_16: u8 = 40;

pub const CODE_SUPER_0: u8 = 41;
pub const CODE_SUPER_1: u8 = 42;
pub const CODE_SUPER_2: u8 = 43;
pub const CODE_SUPER_3: u8 = 44;
pub const CODE_SUPER_4: u8 = 45;
pub const CODE_SUPER_5: u8 = 46;
pub const CODE_SUPER_6: u8 = 47;
pub const CODE_SUPER_7: u8 = 48;
pub const CODE_SUPER_8: u8 = 49;
pub const CODE_SUPER_9: u8 = 50;
pub const CODE_SUPER_10: u8 = 51;
pub const CODE_SUPER_11: u8 = 52;
pub const CODE_SUPER_12: u8 = 53;
pub const CODE_SUPER_13: u8 = 54;
pub const CODE_SUPER_14: u8 = 55;
pub const CODE_SUPER_15: u8 = 56;
pub const CODE_SUPER_16: u8 = 57;

pub const CODE_JUMP: u8 = 58;
pub const CODE_LOOP: u8 = 59;
pub const CODE_JUMP_IF: u8 = 60;
pub const CODE_AND: u8 = 61;
pub const CODE_OR: u8 = 62;

pub const CODE_CLOSE_UPVALUE: u8 = 63;
pub const CODE_RETURN: u8 = 64;

pub const CODE_CLOSURE: u8 = 65;
pub const CODE_CONSTRUCT: u8 = 66;
pub const CODE_FOREIGN_CONSTRUCT: u8 = 67;
pub const CODE_CLASS: u8 = 68;
pub const CODE_END_CLASS: u8 = 69;
pub const CODE_FOREIGN_CLASS: u8 = 70;
pub const CODE_METHOD_INSTANCE: u8 = 71;
pub const CODE_METHOD_STATIC: u8 = 72;
pub const CODE_END_MODULE: u8 = 73;
pub const CODE_IMPORT_MODULE: u8 = 74;
pub const CODE_IMPORT_VARIABLE: u8 = 75;
pub const CODE_END: u8 = 76;
