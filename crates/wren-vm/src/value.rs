//! Values, and references to objects.

use core::fmt;
use core::marker::PhantomData;

use crate::fibers::Fiber;
use crate::heap::{Class, Closure, Foreign, Instance, List, Map, Range, Str};

/// A Wren value in 8 bytes.
///
/// Numbers are stored as they are. Everything else is encoded as a NaN that
/// arithmetic doesn't produce: `null`, the booleans, and references to objects,
/// which consist of the kind of the object and its index.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct Value(u64);

const QUIET_NAN: u64 = 0x7ffc_0000_0000_0000;
const OBJECT: u64 = 0xfffc_0000_0000_0000;
const KIND_SHIFT: u32 = 32;
#[cfg(debug_assertions)]
const GENERATION_SHIFT: u32 = 36;
/// Generations have to fit in a value.
#[cfg(debug_assertions)]
pub(crate) const GENERATION_MASK: u16 = 0xfff;

/// The kinds of objects a value can refer to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    Instance,
    String,
    List,
    Range,
    Closure,
    Class,
    Map,
    Fiber,
    Foreign,
}

impl Value {
    pub(crate) const NULL: Self = Self(QUIET_NAN | 1);
    pub(crate) const FALSE: Self = Self(QUIET_NAN | 2);
    pub(crate) const TRUE: Self = Self(QUIET_NAN | 3);
    /// A variable that is declared, but not defined yet. Scripts never see it.
    pub(crate) const UNDEFINED: Self = Self(QUIET_NAN | 4);

    /// A NaN must come from arithmetic, not from outside of the VM.
    #[inline(always)]
    pub(crate) fn number(number: f64) -> Self {
        Self(number.to_bits())
    }

    #[inline(always)]
    pub(crate) fn bool(value: bool) -> Self {
        if value {
            Self::TRUE
        } else {
            Self::FALSE
        }
    }

    #[inline(always)]
    pub(crate) fn is_number(self) -> bool {
        self.0 & QUIET_NAN != QUIET_NAN
    }

    #[inline(always)]
    pub(crate) fn as_number(self) -> Option<f64> {
        self.is_number().then(|| f64::from_bits(self.0))
    }

    /// The number this is, if it is a whole one from 0 to `u32::MAX`.
    #[inline(always)]
    pub(crate) fn as_index(self) -> Option<usize> {
        // Other values are NaN here, which is not equal to anything.
        let number = f64::from_bits(self.0);
        let index = number as u32;
        (f64::from(index) == number).then_some(index as usize)
    }

    #[inline(always)]
    pub(crate) fn to_bits(self) -> u64 {
        self.0
    }

    #[inline(always)]
    pub(crate) fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// Whether a condition with this value is false.
    #[inline(always)]
    pub(crate) fn is_falsy(self) -> bool {
        self == Self::FALSE || self == Self::NULL
    }

    #[inline(always)]
    pub(crate) fn is_object(self) -> bool {
        self.0 & OBJECT == OBJECT
    }

    #[inline(always)]
    pub(crate) fn kind(self) -> Option<Kind> {
        if !self.is_object() {
            return None;
        }
        Some(match (self.0 >> KIND_SHIFT) & 0xf {
            0 => Kind::Instance,
            1 => Kind::String,
            2 => Kind::List,
            3 => Kind::Range,
            4 => Kind::Closure,
            5 => Kind::Class,
            6 => Kind::Map,
            7 => Kind::Fiber,
            _ => Kind::Foreign,
        })
    }

    /// The object this refers to, if it is a `T`.
    #[inline(always)]
    pub(crate) fn as_object<T: Object>(self) -> Option<Id<T>> {
        let tag = (OBJECT >> KIND_SHIFT) | T::KIND as u64;
        // Leaves out the generation, which is 0 in release builds.
        #[cfg(debug_assertions)]
        let found = (self.0 >> KIND_SHIFT) & !(u64::from(GENERATION_MASK) << 4);
        #[cfg(not(debug_assertions))]
        let found = self.0 >> KIND_SHIFT;
        (found == tag).then_some(Id {
            index: self.0 as u32,
            #[cfg(debug_assertions)]
            generation: (self.0 >> GENERATION_SHIFT) as u16 & GENERATION_MASK,
            object: PhantomData,
        })
    }
}

/// `null`.
impl Default for Value {
    fn default() -> Self {
        Self::NULL
    }
}

impl<T: Object> From<Id<T>> for Value {
    #[inline(always)]
    fn from(id: Id<T>) -> Self {
        #[cfg(debug_assertions)]
        let generation = u64::from(id.generation) << GENERATION_SHIFT;
        #[cfg(not(debug_assertions))]
        let generation = 0;
        Self(OBJECT | generation | (T::KIND as u64) << KIND_SHIFT | u64::from(id.index))
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NULL => f.write_str("null"),
            Self::FALSE => f.write_str("false"),
            Self::TRUE => f.write_str("true"),
            Self::UNDEFINED => f.write_str("undefined"),
            _ => match (self.as_number(), self.kind()) {
                (Some(number), _) => write!(f, "{number}"),
                (_, Some(kind)) => write!(f, "{kind:?}({})", self.0 as u32),
                _ => write!(f, "invalid({:x})", self.0),
            },
        }
    }
}

/// An object that a [`Value`] can refer to.
pub(crate) trait Object {
    const KIND: Kind;
}

impl Object for Instance {
    const KIND: Kind = Kind::Instance;
}
impl Object for Str {
    const KIND: Kind = Kind::String;
}
impl Object for List {
    const KIND: Kind = Kind::List;
}
impl Object for Map {
    const KIND: Kind = Kind::Map;
}
impl Object for Range {
    const KIND: Kind = Kind::Range;
}
impl Object for Closure {
    const KIND: Kind = Kind::Closure;
}
impl Object for Class {
    const KIND: Kind = Kind::Class;
}
impl Object for Fiber {
    const KIND: Kind = Kind::Fiber;
}
impl Object for Foreign {
    const KIND: Kind = Kind::Foreign;
}

/// Refers to an object of type `T` in the heap.
///
/// Debug builds also store which use of the slot is meant, so that using an
/// object after it was collected panics.
pub(crate) struct Id<T> {
    pub(crate) index: u32,
    #[cfg(debug_assertions)]
    pub(crate) generation: u16,
    pub(crate) object: PhantomData<fn() -> T>,
}

impl<T> Clone for Id<T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Id<T> {}

impl<T> PartialEq for Id<T> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl<T> Eq for Id<T> {}

impl<T> fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({})", self.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_other_values_are_distinct() {
        assert_eq!(size_of::<Value>(), 8);
        for number in [0.0, -0.0, 1.5, f64::MAX, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(Value::number(number).as_number(), Some(number));
            assert!(!Value::number(number).is_object());
        }
        // Processors differ in the sign of the NaN they produce.
        let zero = core::hint::black_box(0.0);
        for nan in [f64::NAN, -f64::NAN, zero / zero, -(zero / zero)] {
            assert!(Value::number(nan).as_number().unwrap().is_nan());
        }
        for value in [Value::NULL, Value::FALSE, Value::TRUE, Value::UNDEFINED] {
            assert_eq!(value.as_number(), None);
            assert_eq!(value.kind(), None);
        }
        assert!(Value::NULL.is_falsy() && Value::FALSE.is_falsy());
        assert!(!Value::TRUE.is_falsy() && !Value::number(0.0).is_falsy());
    }

    #[test]
    fn only_whole_numbers_are_indices() {
        let index = |number| Value::number(number).as_index();
        assert_eq!(index(0.0), Some(0));
        assert_eq!(index(-0.0), Some(0));
        assert_eq!(index(4294967295.0), Some(u32::MAX as usize));
        for number in [4294967296.0, -1.0, 0.5, f64::INFINITY, f64::NAN] {
            assert_eq!(index(number), None);
        }
        for value in [Value::NULL, Value::FALSE, Value::TRUE] {
            assert_eq!(value.as_index(), None);
        }
    }

    #[test]
    fn a_reference_keeps_its_kind_and_index() {
        let id = Id::<List> {
            index: u32::MAX,
            #[cfg(debug_assertions)]
            generation: GENERATION_MASK,
            object: PhantomData,
        };
        let value = Value::from(id);
        assert_eq!(value.kind(), Some(Kind::List));
        assert_eq!(value.as_object::<List>(), Some(id));
        assert_eq!(value.as_object::<Str>(), None);
        assert_eq!(value.as_number(), None);
    }
}
