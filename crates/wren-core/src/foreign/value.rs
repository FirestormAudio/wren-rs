//! Reading Wren values.

use std::any::TypeId;
use std::cell::{Ref, RefCell, RefMut};
use std::marker::PhantomData;
use std::os::raw::c_int;
use std::ptr;
use std::slice;

use crate::error::{WrenError, WrenResult};
use crate::vm::ffi;

use super::{value_ptr, ForeignHeader, Function, Handle, WrenForeign};

// How the C VM represents values that are not objects.
const NOT_A_NUMBER: u64 = 0x7ffc << 48;
const NULL: u64 = NOT_A_NUMBER | 1;
const FALSE: u64 = NOT_A_NUMBER | 2;
const TRUE: u64 = NOT_A_NUMBER | 3;
const UNDEFINED: u64 = NOT_A_NUMBER | 4;

/// A Wren value.
///
/// It can't be kept while Wren code runs. Use a [`Handle`] for that.
#[derive(Clone, Copy, Debug)]
pub struct Value<'a> {
    raw: u64,
    pub(super) vm: *mut ffi::WrenVM,
    lifetime: PhantomData<&'a ()>,
}

impl<'a> Value<'a> {
    /// # Safety
    /// During `'a`, `vm` must be live, the value reachable, and nothing may
    /// change objects of the VM that existed before.
    pub(crate) unsafe fn new(vm: *mut ffi::WrenVM, raw: u64) -> Self {
        Self {
            raw,
            vm,
            lifetime: PhantomData,
        }
    }

    pub(crate) fn raw(self) -> u64 {
        self.raw
    }

    /// The value as a `T`, or `None` if it is not one.
    pub fn get<T: FromWren<'a>>(self) -> Option<T> {
        T::from_wren(self).ok()
    }

    /// The value as a `T`, or an error that says what it should have been.
    pub fn to<T: FromWren<'a>>(self) -> WrenResult<T> {
        T::from_wren(self).map_err(|reason| reason.error::<T>("The value"))
    }

    fn bytes(self) -> Option<&'a [u8]> {
        let mut length: c_int = 0;
        // SAFETY: strings never change, and this one is reachable during `'a`.
        unsafe {
            let bytes = ffi::shimValueString(self.raw, &raw mut length);
            (!bytes.is_null()).then(|| slice::from_raw_parts(bytes.cast(), length as usize))
        }
    }

    /// The cell with the `T` that this object holds.
    pub(super) fn cell<T: WrenForeign>(self) -> Result<&'a RefCell<T>, Mismatch> {
        // SAFETY: a non-null result points at a header written by `new_foreign`,
        // which says what follows. The object is reachable during `'a`.
        unsafe {
            let data: *mut u8 = ffi::shimValueTypedForeign(self.vm, self.raw).cast();
            if !data.is_null()
                && data.cast::<ForeignHeader>().read_unaligned().type_id == TypeId::of::<T>()
            {
                return Ok(&*value_ptr(data));
            }
        }
        Err(Mismatch::Class(T::class_name()))
    }
}

/// A Wren list.
#[derive(Clone, Copy, Debug)]
pub struct List<'a> {
    elements: &'a [u64],
    vm: *mut ffi::WrenVM,
}

impl<'a> List<'a> {
    /// The number of elements.
    pub fn len(self) -> usize {
        self.elements.len()
    }

    /// Whether there are no elements.
    pub fn is_empty(self) -> bool {
        self.elements.is_empty()
    }

    /// The element at `index`, which starts at 0.
    pub fn get(self, index: usize) -> Option<Value<'a>> {
        let raw = *self.elements.get(index)?;
        // SAFETY: the element is as reachable as the list.
        Some(unsafe { Value::new(self.vm, raw) })
    }

    /// All elements.
    pub fn iter(self) -> impl Iterator<Item = Value<'a>> {
        (0..self.len()).filter_map(move |index| self.get(index))
    }
}

/// A Wren map.
#[derive(Clone, Copy, Debug)]
pub struct Map<'a> {
    /// Unused entries have an undefined key.
    entries: &'a [[u64; 2]],
    count: usize,
    vm: *mut ffi::WrenVM,
}

impl<'a> Map<'a> {
    /// The number of entries.
    pub fn len(self) -> usize {
        self.count
    }

    /// Whether there are no entries.
    pub fn is_empty(self) -> bool {
        self.count == 0
    }

    /// The value of the key `key`. This compares it to one key after the other.
    pub fn get(self, key: &str) -> Option<Value<'a>> {
        self.iter()
            .find(|(found, _)| found.bytes() == Some(key.as_bytes()))
            .map(|(_, value)| value)
    }

    /// All keys and values, in no particular order.
    pub fn iter(self) -> impl Iterator<Item = (Value<'a>, Value<'a>)> {
        // SAFETY: keys and values are as reachable as the map.
        let value = move |raw| unsafe { Value::new(self.vm, raw) };
        self.entries
            .iter()
            .filter(|[key, _]| *key != UNDEFINED)
            .map(move |[key, entry]| (value(*key), value(*entry)))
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
    pub(super) fn error<'a, T: FromWren<'a>>(self, subject: &str) -> WrenError {
        WrenError::Foreign(self.message(subject, T::EXPECTED))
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
/// use wren_core::foreign::{FromWren, Mismatch, Value};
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

impl<'a> FromWren<'a> for Value<'a> {
    const EXPECTED: &'static str = "a value";

    fn from_wren(value: Self) -> Result<Self, Mismatch> {
        Ok(value)
    }
}

impl<'a> FromWren<'a> for f64 {
    const EXPECTED: &'static str = "a number";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if value.raw & NOT_A_NUMBER == NOT_A_NUMBER {
            return Err(Mismatch::Type);
        }
        Ok(Self::from_bits(value.raw))
    }
}

/// The nearest `f32`.
impl<'a> FromWren<'a> for f32 {
    const EXPECTED: &'static str = f64::EXPECTED;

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
                if number >= Self::MIN as f64 && number < end && number.trunc() == number {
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

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        match value.raw {
            TRUE => Ok(true),
            FALSE => Ok(false),
            _ => Err(Mismatch::Type),
        }
    }
}

/// The bytes of a string.
impl<'a> FromWren<'a> for &'a [u8] {
    const EXPECTED: &'static str = "a string";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        value.bytes().ok_or(Mismatch::Type)
    }
}

impl<'a> FromWren<'a> for &'a str {
    const EXPECTED: &'static str = "a string";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        str::from_utf8(<&[u8]>::from_wren(value)?)
            .map_err(|_| Mismatch::Expected("a string that is valid UTF-8"))
    }
}

impl<'a> FromWren<'a> for String {
    const EXPECTED: &'static str = "a string";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        <&str>::from_wren(value).map(Self::from)
    }
}

/// `None` stands for null.
impl<'a, T: FromWren<'a>> FromWren<'a> for Option<T> {
    const EXPECTED: &'static str = T::EXPECTED;

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if value.raw == NULL {
            return Ok(None);
        }
        T::from_wren(value).map(Some)
    }
}

impl<'a> FromWren<'a> for List<'a> {
    const EXPECTED: &'static str = "a list";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let (mut elements, mut count) = (ptr::null(), 0);
        // SAFETY: the list is reachable and does not change during `'a`. The
        // pointer can be null if it is empty.
        let elements = unsafe {
            if !ffi::shimValueList(value.raw, &raw mut elements, &raw mut count) {
                return Err(Mismatch::Type);
            }
            match count {
                0 => &[][..],
                _ => slice::from_raw_parts(elements, count as usize),
            }
        };
        Ok(Self {
            elements,
            vm: value.vm,
        })
    }
}

impl<'a> FromWren<'a> for Map<'a> {
    const EXPECTED: &'static str = "a map";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let (mut entries, mut capacity, mut count) = (ptr::null(), 0, 0);
        // SAFETY: the same as for a list.
        let entries = unsafe {
            if !ffi::shimValueMap(
                value.raw,
                &raw mut entries,
                &raw mut capacity,
                &raw mut count,
            ) {
                return Err(Mismatch::Type);
            }
            match capacity {
                0 => &[][..],
                _ => slice::from_raw_parts(entries.cast(), capacity as usize),
            }
        };
        Ok(Self {
            entries,
            count: count as usize,
            vm: value.vm,
        })
    }
}

impl<'a, T: FromWren<'a>> FromWren<'a> for Vec<T> {
    const EXPECTED: &'static str = List::EXPECTED;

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
                    let element = list.get($index).ok_or(Mismatch::Type)?;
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

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        // SAFETY: the value is from this VM, and reachable.
        Ok(unsafe { Self::new(value.vm, value.raw) })
    }
}

impl<'a> FromWren<'a> for Function {
    const EXPECTED: &'static str = "a function";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        // SAFETY: the value is reachable.
        if !unsafe { ffi::shimValueIsFunction(value.raw) } {
            return Err(Mismatch::Type);
        }
        Handle::from_wren(value).map(Self)
    }
}

/// Borrows the object.
impl<'a, T: WrenForeign> FromWren<'a> for Ref<'a, T> {
    const EXPECTED: &'static str = "an object of a foreign class";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let cell = value.cell::<T>()?;
        cell.try_borrow()
            .map_err(|_| Mismatch::InUse(T::class_name()))
    }
}

/// Borrows the object mutably.
impl<'a, T: WrenForeign> FromWren<'a> for RefMut<'a, T> {
    const EXPECTED: &'static str = "an object of a foreign class";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        let cell = value.cell::<T>()?;
        cell.try_borrow_mut()
            .map_err(|_| Mismatch::InUse(T::class_name()))
    }
}

/// Copies the object. `&T` as a parameter does not.
impl<'a, T: WrenForeign + Clone> FromWren<'a> for T {
    const EXPECTED: &'static str = "an object of a foreign class";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        Ref::<T>::from_wren(value).map(|object| T::clone(&object))
    }
}
