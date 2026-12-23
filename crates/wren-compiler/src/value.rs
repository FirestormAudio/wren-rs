//! Value representation for the Wren compiler.
//!
//! `Value` is the tagged-union constant type used in the compiler's constant
//! pool.  Scalars are unboxed; strings and functions are referenced by typed
//! pool indices (`StringId` / `FunctionId`).

use core::fmt;

// ── Pool index types ────────────────────────────────────────────────────

/// Index into the string pool.
///
/// Two `StringId`s with the same value always refer to the same content
/// (strings are deduplicated at creation time).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct StringId(u32);

impl StringId {
    /// Create a `StringId` from a raw index.
    #[inline(always)]
    pub const fn from_raw(index: u32) -> Self {
        Self(index)
    }

    /// Get the raw index.
    #[inline(always)]
    pub const fn index(self) -> u32 {
        self.0
    }
}

impl fmt::Debug for StringId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StringId({})", self.0)
    }
}

/// Index into the function pool.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct FunctionId(u32);

impl FunctionId {
    /// Create a `FunctionId` from a raw index.
    #[inline(always)]
    pub const fn from_raw(index: u32) -> Self {
        Self(index)
    }

    /// Get the raw index.
    #[inline(always)]
    pub const fn index(self) -> u32 {
        self.0
    }
}

impl fmt::Debug for FunctionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FunctionId({})", self.0)
    }
}

// ── Value ───────────────────────────────────────────────────────────────

/// A compile-time constant value.
///
/// Used in the compiler's constant pool.  Scalars are stored inline;
/// variable-sized data (strings, functions) are referenced by pool index.
#[derive(Clone, Copy)]
#[repr(C)]
pub enum Value {
    /// The null value
    Null,

    /// Boolean false
    False,

    /// Boolean true
    True,

    /// Undefined (internal use only — not exposed to users)
    ///
    /// Used for forward-declared module variables during compilation.
    Undefined,

    /// A number (IEEE 754 double-precision float)
    Number(f64),

    /// An interned string constant (index into the string pool).
    String(StringId),

    /// A compiled function / closure body (index into the function pool).
    Function(FunctionId),
}

impl Value {
    // Constructors

    /// Create a null value
    #[inline(always)]
    pub const fn null() -> Self {
        Value::Null
    }

    /// Create an undefined value
    #[inline(always)]
    pub const fn undefined() -> Self {
        Value::Undefined
    }

    /// Create a boolean value
    #[inline(always)]
    pub const fn bool(b: bool) -> Self {
        if b {
            Value::True
        } else {
            Value::False
        }
    }

    /// Create a number value
    #[inline(always)]
    pub const fn number(n: f64) -> Self {
        Value::Number(n)
    }

    // Type checking

    /// Check if value is undefined
    #[inline(always)]
    pub const fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::False, Value::False) => true,
            (Value::True, Value::True) => true,
            (Value::Undefined, Value::Undefined) => true,
            (Value::Number(a), Value::Number(b)) => {
                // Handle NaN: NaN != NaN in Wren (like IEEE 754)
                if a.is_nan() || b.is_nan() {
                    false
                } else {
                    a == b
                }
            }
            // Strings are deduplicated — same id means same content.
            (Value::String(a), Value::String(b)) => a == b,
            // Functions are identity-compared.
            (Value::Function(a), Value::Function(b)) => a == b,
            _ => false,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => write!(f, "null"),
            Value::False => write!(f, "false"),
            Value::True => write!(f, "true"),
            Value::Undefined => write!(f, "undefined"),
            Value::Number(n) => write!(f, "{n}"),
            Value::String(id) => write!(f, "<string@{}>", id.index()),
            Value::Function(id) => write!(f, "<fn@{}>", id.index()),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => write!(f, "null"),
            Value::False => write!(f, "false"),
            Value::True => write!(f, "true"),
            Value::Undefined => write!(f, "undefined"),
            Value::Number(n) => {
                // Format integers without decimal point
                if n.abs() < 1e15 && (*n as i64) as f64 == *n {
                    write!(f, "{}", *n as i64)
                } else {
                    write!(f, "{n}")
                }
            }
            Value::String(id) => write!(f, "<string@{}>", id.index()),
            Value::Function(id) => write!(f, "<fn@{}>", id.index()),
        }
    }
}

impl From<bool> for Value {
    #[inline(always)]
    fn from(b: bool) -> Self {
        Value::bool(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_value_size() {
        assert_eq!(size_of::<Value>(), 16);
    }

    #[test]
    fn test_undefined() {
        let u = Value::undefined();
        assert!(u.is_undefined());
    }

    #[test]
    fn test_equality() {
        assert_eq!(Value::null(), Value::null());
        assert_eq!(Value::bool(true), Value::bool(true));
        assert_eq!(Value::bool(false), Value::bool(false));
        assert_eq!(Value::number(42.0), Value::number(42.0));
        assert_eq!(
            Value::String(StringId::from_raw(0)),
            Value::String(StringId::from_raw(0)),
        );

        assert_ne!(Value::null(), Value::bool(false));
        assert_ne!(Value::bool(true), Value::bool(false));
        assert_ne!(Value::number(1.0), Value::number(2.0));
        assert_ne!(
            Value::String(StringId::from_raw(0)),
            Value::String(StringId::from_raw(1)),
        );
    }

    #[test]
    fn test_nan_inequality() {
        let nan1 = Value::number(f64::NAN);
        let nan2 = Value::number(f64::NAN);
        assert_ne!(nan1, nan2);
        assert_ne!(nan1, nan1);
    }
}
