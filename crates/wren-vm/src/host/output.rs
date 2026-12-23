//! Making Wren values.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use super::{Function, Handle, WrenForeign};
use crate::builtins::map;
use crate::error::Error;
use crate::heap::{Foreign, Heap, List, Map};
use crate::value::{Id, Value as Raw};
use crate::vm::{Raised, Vm};

/// Where a new Wren value goes: the result of a method, an argument of a call, or
/// an element of a list or map.
pub struct Out<'a> {
    vm: &'a mut Vm,
    slot: &'a mut Raw,
}

impl Out<'_> {
    /// Store null.
    pub fn null(self) -> Result<(), Error> {
        *self.slot = Raw::NULL;
        Ok(())
    }

    /// Store a bool.
    pub fn bool(self, value: bool) -> Result<(), Error> {
        *self.slot = Raw::bool(value);
        Ok(())
    }

    /// Store a number.
    #[inline]
    pub fn number(self, value: f64) -> Result<(), Error> {
        // The bits of other NaNs could stand for something else.
        let value = if value.is_nan() { f64::NAN } else { value };
        *self.slot = Raw::number(value);
        Ok(())
    }

    /// Store a new string.
    pub fn string(self, value: &str) -> Result<(), Error> {
        self.bytes(value.as_bytes())
    }

    /// Store a new string that may not be valid UTF-8.
    pub fn bytes(self, value: &[u8]) -> Result<(), Error> {
        *self.slot = self.vm.allocate(|heap| heap.try_string(value))?;
        Ok(())
    }

    /// Store a new list.
    pub fn list<T: IntoWren>(self, items: impl IntoIterator<Item = T>) -> Result<(), Error> {
        let vm = self.vm;
        let iterator = items.into_iter();
        let mut items = vm.allocate(|heap| heap.with_capacity(iterator.size_hint().0))?;
        for item in iterator {
            let item = vm.convert(item)?;
            if items.len() == items.capacity() {
                let larger = items.len() + items.len().max(4);
                let mut larger = vm.allocate(|heap| heap.with_capacity(larger))?;
                larger.append(&mut items);
                items = larger;
            }
            items.push(item);
        }
        let list = vm.allocate(|heap| heap.try_new_list(List { items }))?;
        *self.slot = list.into();
        Ok(())
    }

    /// Store a new map. Keys can be null, bools, numbers, strings, and values that
    /// are ranges or classes.
    pub fn map<K: IntoWren, V: IntoWren>(
        self,
        items: impl IntoIterator<Item = (K, V)>,
    ) -> Result<(), Error> {
        let map = self.vm.allocate(|heap| heap.try_new_map(Map::default()))?;
        for (key, value) in items {
            self.vm.insert(map, key, value)?;
        }
        *self.slot = map.into();
        Ok(())
    }
}

impl Vm {
    /// Make a value that nothing refers to yet. As garbage is only collected while
    /// Wren code runs, that is no problem.
    #[inline]
    pub(super) fn convert(&mut self, value: impl IntoWren) -> Result<Raw, Error> {
        let mut raw = Raw::NULL;
        value.into_wren(Out {
            vm: self,
            slot: &mut raw,
        })?;
        Ok(raw)
    }

    fn insert(
        &mut self,
        map: Id<Map>,
        key: impl IntoWren,
        value: impl IntoWren,
    ) -> Result<(), Error> {
        let (key, value) = (self.convert(key)?, self.convert(value)?);
        let max = self.heap.extend_max();
        let result = map::insert(self, map, key, value);
        self.heap.set_max(max);
        result.map_err(|Raised| self.creation_error())
    }

    /// Allocate something for Rust code.
    #[inline]
    pub(super) fn allocate<T>(
        &mut self,
        create: impl FnOnce(&mut Heap) -> Result<T, Raised>,
    ) -> Result<T, Error> {
        let max = self.heap.extend_max();
        let result = create(&mut self.heap);
        self.heap.set_max(max);
        result.map_err(|Raised| self.creation_error())
    }

    #[cold]
    fn creation_error(&mut self) -> Error {
        match self.heap.take_shortage() {
            Some(_) => "Out of memory.".into(),
            None => Error::Foreign(self.take_message().message),
        }
    }
}

/// Types that can be converted to a Wren value, such as the results of foreign
/// methods and the arguments of calls.
///
/// ```
/// use wren_vm::{Error, IntoWren, Out};
///
/// struct Name(String);
///
/// impl IntoWren for Name {
///     fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
///         out.string(&self.0)
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be converted to a Wren value",
    note = "foreign classes need `#[derive(WrenForeign)]`",
    note = "borrowed values such as `Value` and `List` have to be a `Handle`"
)]
pub trait IntoWren {
    /// Store this value in `out`.
    fn into_wren(self, out: Out<'_>) -> Result<(), Error>;
}

macro_rules! numbers {
    ($($type:ty)*) => {
        $(impl IntoWren for $type {
            #[inline]
            fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
                out.number(self as f64)
            }
        })*
    };
}

numbers!(f64 f32 u8 u16 u32 i8 i16 i32);

macro_rules! large_integers {
    ($($type:ty)*) => {
        $(/// The nearest number, which is this one if it has up to 53 bits.
        impl IntoWren for $type {
            #[inline]
            fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
                out.number(self as f64)
            }
        })*
    };
}

large_integers!(u64 usize i64 isize);

impl IntoWren for bool {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.bool(self)
    }
}

/// Null.
impl IntoWren for () {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.null()
    }
}

impl IntoWren for &str {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.string(self)
    }
}

impl IntoWren for String {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.string(&self)
    }
}

impl IntoWren for &String {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.string(self)
    }
}

/// A string.
impl IntoWren for &[u8] {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.bytes(self)
    }
}

/// `None` is null.
impl<T: IntoWren> IntoWren for Option<T> {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        match self {
            Some(value) => value.into_wren(out),
            None => out.null(),
        }
    }
}

/// An `Err` makes the call fail.
impl<T: IntoWren, E: Into<Error>> IntoWren for Result<T, E> {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        self.map_err(Into::into)?.into_wren(out)
    }
}

/// A list.
impl<T: IntoWren> IntoWren for Vec<T> {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.list(self)
    }
}

/// A list.
impl<T: IntoWren, const N: usize> IntoWren for [T; N] {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.list(self)
    }
}

impl IntoWren for &Handle {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        *out.slot = self.raw(out.vm)?;
        Ok(())
    }
}

impl IntoWren for Handle {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        (&self).into_wren(out)
    }
}

impl IntoWren for &Function {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        self.handle().into_wren(out)
    }
}

impl IntoWren for Function {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        self.handle().into_wren(out)
    }
}

/// A new object of the class, which has to be declared already.
impl<T: WrenForeign> IntoWren for T {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        let object = Foreign {
            class: Some(out.vm.class_of_type::<T>()?),
            data: Some(Rc::new(RefCell::new(self))),
        };
        let object = out.vm.allocate(|heap| heap.try_new_foreign(object))?;
        *out.slot = object.into();
        Ok(())
    }
}

/// The arguments of a call: a tuple of up to 8 values, such as `(1.0, "a")` or
/// `()`.
pub trait Args: arguments::Store {}

pub(super) mod arguments {
    use super::{Error, Raw, Vm};

    /// Where the converted arguments go.
    pub struct Slots<'a>(pub(in super::super) &'a mut [Raw]);

    pub trait Store {
        const COUNT: usize;

        /// Convert the arguments.
        fn store(self, vm: &mut Vm, slots: Slots<'_>) -> Result<(), Error>;
    }
}

macro_rules! tuples {
    ($($count:literal: $($name:ident $index:tt)*;)*) => {
        $(impl<$($name: IntoWren),*> Args for ($($name,)*) {}

        impl<$($name: IntoWren),*> arguments::Store for ($($name,)*) {
            const COUNT: usize = $count;

            #[inline]
            fn store(self, _vm: &mut Vm, _slots: arguments::Slots<'_>) -> Result<(), Error> {
                $(_slots.0[$index] = _vm.convert(self.$index)?;)*
                Ok(())
            }
        })*
    };
}

tuples! {
    0: ;
    1: A 0;
    2: A 0 B 1;
    3: A 0 B 1 C 2;
    4: A 0 B 1 C 2 D 3;
    5: A 0 B 1 C 2 D 3 E 4;
    6: A 0 B 1 C 2 D 3 E 4 F 5;
    7: A 0 B 1 C 2 D 3 E 4 F 5 G 6;
    8: A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7;
}

macro_rules! tuple_lists {
    ($($($name:ident $index:tt)*;)*) => {
        $(/// A list.
        impl<$($name: IntoWren),*> IntoWren for ($($name,)*) {
            fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
                let items = [$(out.vm.convert(self.$index)?),*];
                let items = items.into();
                let list = out.vm.allocate(|heap| heap.try_new_list(List { items }))?;
                *out.slot = list.into();
                Ok(())
            }
        })*
    };
}

tuple_lists! {
    A 0;
    A 0 B 1;
    A 0 B 1 C 2;
    A 0 B 1 C 2 D 3;
    A 0 B 1 C 2 D 3 E 4;
    A 0 B 1 C 2 D 3 E 4 F 5;
    A 0 B 1 C 2 D 3 E 4 F 5 G 6;
    A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7;
}

/// A list that can be changed. See [`Vm::list_mut`].
pub struct ListMut<'a> {
    vm: &'a mut Vm,
    list: Id<List>,
}

impl<'a> ListMut<'a> {
    pub(super) fn new(vm: &'a mut Vm, list: Id<List>) -> Self {
        Self { vm, list }
    }

    /// Add an element at the end.
    pub fn push(&mut self, value: impl IntoWren) -> Result<(), Error> {
        self.vm.collect_if_needed(self.list.into())?;
        let raw = self.vm.convert(value)?;
        let list = self.list;
        self.vm.allocate(|heap| heap.push(list, raw))
    }

    /// Replace the element at `index`, which starts at 0.
    pub fn set(&mut self, index: usize, value: impl IntoWren) -> Result<(), Error> {
        self.vm.collect_if_needed(self.list.into())?;
        let raw = self.vm.convert(value)?;
        let items = &mut self.vm.heap.list_mut(self.list).items;
        let count = items.len();
        match items.get_mut(index) {
            Some(item) => *item = raw,
            None => {
                return Err(format!(
                    "The index {index} is out of bounds, as the list has {count} elements."
                )
                .into())
            }
        }
        Ok(())
    }
}

/// A map that can be changed. See [`Vm::map_mut`].
pub struct MapMut<'a> {
    vm: &'a mut Vm,
    map: Id<Map>,
}

impl<'a> MapMut<'a> {
    pub(super) fn new(vm: &'a mut Vm, map: Id<Map>) -> Self {
        Self { vm, map }
    }

    /// Set the value of a key. An error if the key is an object that can't be one.
    pub fn insert(&mut self, key: impl IntoWren, value: impl IntoWren) -> Result<(), Error> {
        self.vm.collect_if_needed(self.map.into())?;
        self.vm.insert(self.map, key, value)
    }
}
