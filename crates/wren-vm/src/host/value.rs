//! Reading Wren values.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell, RefMut};
use core::fmt;

use super::{Function, Handle, WrenForeign};
use crate::builtins::map;
use crate::error::Error;
use crate::heap;
use crate::value::{Id, Kind as RawKind, Value as Raw};
use crate::vm::Vm;

/// A Wren value.
///
/// It borrows the VM, so it can't be kept while Wren code runs. Use a [`Handle`] for
/// that.
#[derive(Clone, Copy)]
pub struct Value<'a> {
    pub(crate) raw: Raw,
    vm: &'a Vm,
}

/// What a [`Value`] is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Kind {
    /// Null.
    Null,
    /// `true` or `false`.
    Bool,
    /// A number.
    Num,
    /// A string.
    String,
    /// A list.
    List,
    /// A map.
    Map,
    /// A function.
    Function,
    /// An object of a foreign class.
    Foreign,
    /// Something that Rust can only keep, and pass to Wren: a range, a class, a
    /// fiber, or an instance of a class.
    Other,
}

impl<'a> Value<'a> {
    #[inline(always)]
    pub(crate) fn new(vm: &'a Vm, raw: Raw) -> Self {
        Self { raw, vm }
    }

    /// What this value is.
    pub fn kind(self) -> Kind {
        match self.raw.kind() {
            Some(RawKind::String) => Kind::String,
            Some(RawKind::List) => Kind::List,
            Some(RawKind::Map) => Kind::Map,
            Some(RawKind::Closure) => Kind::Function,
            Some(RawKind::Foreign) => Kind::Foreign,
            Some(RawKind::Instance | RawKind::Range | RawKind::Class | RawKind::Fiber) => {
                Kind::Other
            }
            None if self.raw.is_number() => Kind::Num,
            None if self.raw == Raw::NULL => Kind::Null,
            None => Kind::Bool,
        }
    }

    /// The value as a `T`, or `None` if it is not one.
    pub fn get<T: FromWren<'a>>(self) -> Option<T> {
        T::from_wren(self).ok()
    }

    /// The value as a `T`, or an error that says what it should have been.
    pub fn to<T: FromWren<'a>>(self) -> Result<T, Error> {
        T::from_wren(self).map_err(|reason| reason.error::<T>("The value"))
    }

    /// The cell with the `T` that this object holds.
    #[inline]
    fn cell<T: WrenForeign>(self) -> Result<&'a RefCell<T>, Mismatch> {
        let cell = self.vm.foreign_cell(self.raw);
        match cell {
            Some(cell) => Ok(cell),
            None => Err(Mismatch::Class(T::NAME)),
        }
    }
}

impl fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.get::<&str>() {
            Some(text) => text.fmt(f),
            None => self.raw.fmt(f),
        }
    }
}

/// A Wren list.
#[derive(Clone, Copy)]
pub struct List<'a> {
    id: Id<heap::List>,
    vm: &'a Vm,
}

impl<'a> List<'a> {
    pub(super) fn id(self) -> Id<heap::List> {
        self.id
    }

    fn items(self) -> &'a [Raw] {
        &self.vm.heap.list(self.id).items
    }

    /// The number of elements.
    pub fn len(self) -> usize {
        self.items().len()
    }

    /// Whether there are no elements.
    pub fn is_empty(self) -> bool {
        self.items().is_empty()
    }

    /// The element at `index`, which starts at 0.
    pub fn get(self, index: usize) -> Option<Value<'a>> {
        let raw = *self.items().get(index)?;
        Some(Value::new(self.vm, raw))
    }

    /// All elements.
    pub fn iter(self) -> impl Iterator<Item = Value<'a>> {
        self.items()
            .iter()
            .map(move |&raw| Value::new(self.vm, raw))
    }
}

impl fmt::Debug for List<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.items()).finish()
    }
}

/// A Wren map.
#[derive(Clone, Copy)]
pub struct Map<'a> {
    id: Id<heap::Map>,
    vm: &'a Vm,
}

impl<'a> Map<'a> {
    pub(super) fn id(self) -> Id<heap::Map> {
        self.id
    }

    /// The number of entries.
    pub fn len(self) -> usize {
        self.vm.heap.map(self.id).count
    }

    /// Whether there are no entries.
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// The value of the key `key`.
    pub fn get(self, key: &str) -> Option<Value<'a>> {
        let raw = map::get_string(self.vm, self.id, key.as_bytes())?;
        Some(Value::new(self.vm, raw))
    }

    /// All keys and values, in no particular order.
    pub fn iter(self) -> impl Iterator<Item = (Value<'a>, Value<'a>)> {
        let value = move |raw| Value::new(self.vm, raw);
        let entries = self.vm.heap.map(self.id).entries.iter();
        entries
            .filter(|entry| entry.key != Raw::UNDEFINED)
            .map(move |entry| (value(entry.key), value(entry.value)))
    }
}

impl fmt::Debug for Map<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// Why a value could not be converted.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Mismatch {
    /// It is not what [`FromWren::EXPECTED`] says.
    Type,
    /// It is not what this says, such as `"a positive number"`.
    Expected(&'static str),
    /// It is not an object of the class with this name.
    Class(&'static str),
    /// It is an object of the class with this name that is borrowed already.
    InUse(&'static str),
    /// An element of a list could not be converted.
    Element {
        /// The index of the element.
        index: usize,
        /// The [`FromWren::EXPECTED`] of the element.
        expected: &'static str,
        /// What is wrong with it.
        reason: Box<Mismatch>,
    },
}

impl Mismatch {
    #[cold]
    pub(super) fn error<'a, T: FromWren<'a>>(self, subject: &str) -> Error {
        Error::Foreign(self.message(subject, T::EXPECTED))
    }

    fn message(self, subject: &str, expected: &str) -> String {
        match self {
            Self::Type => format!("{subject} must be {expected}."),
            Self::Expected(expected) => format!("{subject} must be {expected}."),
            Self::Class(name) => {
                let article = if name.starts_with(['A', 'E', 'I', 'O', 'U']) {
                    "an"
                } else {
                    "a"
                };
                format!("{subject} must be {article} {name}.")
            }
            Self::InUse(name) => format!("{name} is already in use."),
            Self::Element {
                index,
                expected,
                reason,
            } => {
                let (first, rest) = subject.split_at(1);
                let subject = format!("Element {index} of {}{rest}", first.to_lowercase());
                reason.message(&subject, expected)
            }
        }
    }

    #[cold]
    fn element<'a, T: FromWren<'a>>(self, index: usize) -> Self {
        Self::Element {
            index,
            expected: T::EXPECTED,
            reason: Box::new(self),
        }
    }
}

/// Types that a Wren value can be converted to, such as the parameters of
/// foreign methods.
///
/// ```
/// use wren_vm::{FromWren, Mismatch, Value};
///
/// enum Input {
///     Constant(f64),
///     Named(String),
/// }
///
/// impl<'a> FromWren<'a> for Input {
///     const EXPECTED: &'static str = "a number or string";
///
///     fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
///         if let Some(number) = value.get() {
///             return Ok(Self::Constant(number));
///         }
///         value.get().map(Self::Named).ok_or(Mismatch::Type)
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be made from a Wren value",
    note = "foreign classes need `#[derive(WrenForeign)]`, and `Clone` unless the parameter is a reference"
)]
pub trait FromWren<'a>: Sized {
    /// What a value has to be, as part of an error message: `"a number"`.
    const EXPECTED: &'static str;

    /// Convert `value`.
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch>;
}

/// Like `ok_or`, but that always creates and drops a `Mismatch`, which is slow.
#[inline]
pub(super) fn some<T>(value: Option<T>) -> Result<T, Mismatch> {
    match value {
        Some(value) => Ok(value),
        None => Err(Mismatch::Type),
    }
}

impl<'a> FromWren<'a> for Value<'a> {
    const EXPECTED: &'static str = "a value";

    fn from_wren(value: Self) -> Result<Self, Mismatch> {
        Ok(value)
    }
}

impl<'a> FromWren<'a> for f64 {
    const EXPECTED: &'static str = "a number";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        some(value.raw.as_number())
    }
}

/// The nearest `f32`.
impl<'a> FromWren<'a> for f32 {
    const EXPECTED: &'static str = f64::EXPECTED;

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        Ok(f64::from_wren(value)? as Self)
    }
}

macro_rules! integers {
    ($($type:ty: $expected:expr,)*) => {
        $(impl<'a> FromWren<'a> for $type {
            const EXPECTED: &'static str = $expected;

            fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
                let number = f64::from_wren(value)?;
                // The largest integers are not an `f64`, but the power of two
                // that follows them is.
                let end = (Self::MAX / 2 + 1) as f64 * 2.0;
                if number >= Self::MIN as f64 && number < end && libm::trunc(number) == number {
                    Ok(number as Self)
                } else {
                    Err(Mismatch::Type)
                }
            }
        })*
    };
}

integers! {
    u8: "a whole number from 0 to 255",
    u16: "a whole number from 0 to 65535",
    u32: "a whole number from 0 to 4294967295",
    u64: "a whole number from 0 to 18446744073709551615",
    usize: "a whole number that is not negative",
    i8: "a whole number from -128 to 127",
    i16: "a whole number from -32768 to 32767",
    i32: "a whole number from -2147483648 to 2147483647",
    i64: "a whole number from -9223372036854775808 to 9223372036854775807",
    isize: "a whole number",
}

impl<'a> FromWren<'a> for bool {
    const EXPECTED: &'static str = "a bool";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        match value.raw {
            Raw::TRUE => Ok(true),
            Raw::FALSE => Ok(false),
            _ => Err(Mismatch::Type),
        }
    }
}

/// The bytes of a string.
impl<'a> FromWren<'a> for &'a [u8] {
    const EXPECTED: &'static str = "a string";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        some(value.vm.bytes(value.raw))
    }
}

impl<'a> FromWren<'a> for &'a str {
    const EXPECTED: &'static str = "a string";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        core::str::from_utf8(<&[u8]>::from_wren(value)?)
            .map_err(|_| Mismatch::Expected("a string that is valid UTF-8"))
    }
}

impl<'a> FromWren<'a> for String {
    const EXPECTED: &'static str = "a string";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        <&str>::from_wren(value).map(Self::from)
    }
}

/// `None` stands for null.
impl<'a, T: FromWren<'a>> FromWren<'a> for Option<T> {
    const EXPECTED: &'static str = T::EXPECTED;

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if value.raw == Raw::NULL {
            return Ok(None);
        }
        T::from_wren(value).map(Some)
    }
}

impl<'a> FromWren<'a> for List<'a> {
    const EXPECTED: &'static str = "a list";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let id = some(value.raw.as_object())?;
        Ok(Self { id, vm: value.vm })
    }
}

impl<'a> FromWren<'a> for Map<'a> {
    const EXPECTED: &'static str = "a map";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let id = some(value.raw.as_object())?;
        Ok(Self { id, vm: value.vm })
    }
}

impl<'a, T: FromWren<'a>> FromWren<'a> for Vec<T> {
    const EXPECTED: &'static str = List::EXPECTED;

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let elements = List::from_wren(value)?.iter().enumerate();
        elements
            .map(|(index, element)| {
                T::from_wren(element).map_err(|reason| reason.element::<T>(index))
            })
            .collect()
    }
}

macro_rules! tuples {
    ($($count:literal: $($name:ident $index:tt)*;)*) => {
        $(/// A list with one element for each field.
        impl<'a, $($name: FromWren<'a>),*> FromWren<'a> for ($($name,)*) {
            const EXPECTED: &'static str = concat!("a list of length ", $count);

            fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
                let list = List::from_wren(value).map_err(|_| Mismatch::Type)?;
                if list.len() != $count {
                    return Err(Mismatch::Type);
                }
                Ok(($({
                    let element = some(list.get($index))?;
                    $name::from_wren(element).map_err(|reason| reason.element::<$name>($index))?
                },)*))
            }
        })*
    };
}

tuples! {
    1: A 0;
    2: A 0 B 1;
    3: A 0 B 1 C 2;
    4: A 0 B 1 C 2 D 3;
    5: A 0 B 1 C 2 D 3 E 4;
    6: A 0 B 1 C 2 D 3 E 4 F 5;
    7: A 0 B 1 C 2 D 3 E 4 F 5 G 6;
    8: A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7;
}

impl<'a> FromWren<'a> for Handle {
    const EXPECTED: &'static str = "a value";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        Ok(Self::new(&value.vm.host.handles, value.raw))
    }
}

impl<'a> FromWren<'a> for Function {
    const EXPECTED: &'static str = "a function";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if value.raw.kind() != Some(RawKind::Closure) {
            return Err(Mismatch::Type);
        }
        Handle::from_wren(value).map(Self)
    }
}

/// Borrows the object.
impl<'a, T: WrenForeign> FromWren<'a> for Ref<'a, T> {
    const EXPECTED: &'static str = "an object of a foreign class";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let cell = value.cell::<T>()?;
        cell.try_borrow().map_err(|_| Mismatch::InUse(T::NAME))
    }
}

/// Borrows the object mutably.
impl<'a, T: WrenForeign> FromWren<'a> for RefMut<'a, T> {
    const EXPECTED: &'static str = "an object of a foreign class";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let cell = value.cell::<T>()?;
        cell.try_borrow_mut().map_err(|_| Mismatch::InUse(T::NAME))
    }
}

/// Copies the object. `&T` as a parameter does not.
impl<'a, T: WrenForeign + Clone> FromWren<'a> for T {
    const EXPECTED: &'static str = "an object of a foreign class";

    #[inline]
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        Ref::<T>::from_wren(value).map(|object| T::clone(&object))
    }
}

/// Why an argument could not be converted. The one with the number 0 is the
/// receiver.
#[cold]
pub(super) fn argument_error<'a, T: FromWren<'a>>(index: usize, reason: Mismatch) -> Error {
    match index {
        0 => reason.error::<T>("The receiver"),
        _ => reason.error::<T>(&format!("Argument {index}")),
    }
}
