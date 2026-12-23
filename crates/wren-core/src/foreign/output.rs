//! Making Wren values.

use std::marker::PhantomData;
use std::os::raw::c_int;

use crate::error::{WrenError, WrenResult};
use crate::vm::{class_value, ffi, CSlotApi};

use super::{new_foreign, Function, Handle, Value, WrenForeign, WrenSlotApi};

/// Where a new Wren value goes: the result of a method, an argument of a call,
/// or an element of a list or map.
///
/// The old value is replaced last, as it may be the receiver of a running method.
pub struct Out<'a> {
    vm: CSlotApi,
    slot: usize,
    /// This slot and those after it are free.
    scratch: usize,
    lifetime: PhantomData<&'a mut ()>,
}

impl Out<'_> {
    /// # Safety
    /// During the lifetime, `vm` must be live and accessible to the caller, and
    /// `slot` must exist. Slots from `scratch` on must not be in use.
    pub(crate) unsafe fn new(vm: *mut ffi::WrenVM, slot: usize, scratch: usize) -> Self {
        Self {
            vm: CSlotApi { vm },
            slot,
            scratch,
            lifetime: PhantomData,
        }
    }

    /// Store null.
    pub fn null(self) -> WrenResult<()> {
        self.vm.set_slot_null(self.slot);
        Ok(())
    }

    /// Store a bool.
    pub fn bool(self, value: bool) -> WrenResult<()> {
        self.vm.set_slot_bool(self.slot, value);
        Ok(())
    }

    /// Store a number.
    pub fn number(self, value: f64) -> WrenResult<()> {
        self.vm.set_slot_double(self.slot, value);
        Ok(())
    }

    /// Store a new string.
    pub fn string(self, value: &str) -> WrenResult<()> {
        self.bytes(value.as_bytes())
    }

    /// Store a new string that may not be valid UTF-8.
    pub fn bytes(self, value: &[u8]) -> WrenResult<()> {
        self.vm.set_slot_bytes(self.slot, value);
        Ok(())
    }

    /// Store a new list.
    pub fn list<T: IntoWren>(self, items: impl IntoIterator<Item = T>) -> WrenResult<()> {
        let (list, element) = (self.scratch, self.scratch + 1);
        self.vm.set_slot_new_list(list);
        for (index, item) in items.into_iter().enumerate() {
            item.into_wren(self.element(element))?;
            self.vm.insert_in_list(list, index, element)?;
        }
        self.finish(list)
    }

    /// Store a new map. Keys can be null, bools, numbers and strings.
    pub fn map<K: IntoWren, V: IntoWren>(
        self,
        items: impl IntoIterator<Item = (K, V)>,
    ) -> WrenResult<()> {
        let (map, key, value) = (self.scratch, self.scratch + 1, self.scratch + 2);
        self.vm.set_slot_new_map(map);
        for (new_key, new_value) in items {
            new_key.into_wren(self.element(key))?;
            new_value.into_wren(self.element(value))?;
            self.vm.set_map_value(map, key, value)?;
        }
        self.finish(map)
    }

    fn element(&self, slot: usize) -> Out<'_> {
        self.vm.ensure_slots(slot + 1);
        // SAFETY: the slot was just created.
        unsafe { Out::new(self.vm.vm, slot, slot + 1) }
    }

    /// Move the value in the slot `from` to where it belongs.
    fn finish(self, from: usize) -> WrenResult<()> {
        // SAFETY: both slots exist.
        unsafe {
            let raw = ffi::shimSlotValue(self.vm.vm, from as c_int);
            ffi::shimSetSlotValue(self.vm.vm, self.slot as c_int, raw);
        }
        Ok(())
    }
}

/// Types that can be converted to a Wren value, such as the results of foreign
/// methods and the arguments of calls.
///
/// ```
/// use wren_core::foreign::{IntoWren, Out};
/// use wren_core::WrenResult;
///
/// struct Name(String);
///
/// impl IntoWren for Name {
///     fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
///         out.string(&self.0)
///     }
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be converted to a Wren value",
    note = "foreign classes need `#[derive(WrenForeign)]`"
)]
pub trait IntoWren {
    /// Store this value in `out`.
    fn into_wren(self, out: Out<'_>) -> WrenResult<()>;
}

macro_rules! numbers {
    ($($type:ty)*) => {
        $(impl IntoWren for $type {
            fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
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
            fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
                out.number(self as f64)
            }
        })*
    };
}

large_integers!(u64 usize i64 isize);

impl IntoWren for bool {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.bool(self)
    }
}

/// Null.
impl IntoWren for () {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.null()
    }
}

impl IntoWren for &str {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.string(self)
    }
}

impl IntoWren for String {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.string(&self)
    }
}

impl IntoWren for &String {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.string(self)
    }
}

/// A string.
impl IntoWren for &[u8] {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.bytes(self)
    }
}

/// `None` is null.
impl<T: IntoWren> IntoWren for Option<T> {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        match self {
            Some(value) => value.into_wren(out),
            None => out.null(),
        }
    }
}

/// An `Err` makes the call fail.
impl<T: IntoWren, E: Into<WrenError>> IntoWren for Result<T, E> {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        self.map_err(Into::into)?.into_wren(out)
    }
}

/// A list.
impl<T: IntoWren> IntoWren for Vec<T> {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.list(self)
    }
}

/// A list.
impl<T: IntoWren, const N: usize> IntoWren for [T; N] {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        out.list(self)
    }
}

impl IntoWren for Value<'_> {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        // SAFETY: the slot exists. All values that can exist now are from this
        // VM, except for those of another one that is borrowed as well.
        unsafe {
            if self.vm != out.vm.vm {
                return Err("The value belongs to another VM.".into());
            }
            ffi::shimSetSlotValue(out.vm.vm, out.slot as c_int, self.raw());
        }
        Ok(())
    }
}

impl IntoWren for &Handle {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        // SAFETY: the VM is live, and the slot exists.
        unsafe {
            let raw = self.raw(out.vm.vm)?;
            ffi::shimSetSlotValue(out.vm.vm, out.slot as c_int, raw);
        }
        Ok(())
    }
}

impl IntoWren for Handle {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        (&self).into_wren(out)
    }
}

impl IntoWren for &Function {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        self.handle().into_wren(out)
    }
}

impl IntoWren for Function {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        self.handle().into_wren(out)
    }
}

/// A new object of the class, which has to be declared already.
impl<T: WrenForeign> IntoWren for T {
    fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
        let class = out.scratch;
        out.vm.ensure_slots(class + 1);
        // SAFETY: the VM is live, and the slot was just created.
        unsafe {
            let raw = class_value::<T>(out.vm.vm)?;
            ffi::shimSetSlotValue(out.vm.vm, class as c_int, raw);
        }
        new_foreign(&out.vm, out.slot, class, self)
    }
}

/// The arguments of a call: a tuple of up to 8 values, such as `(1.0, "a")` or
/// `()`.
pub trait Args: arguments::Store {}

pub(super) mod arguments {
    use super::{ffi, WrenResult};

    pub trait Store {
        const COUNT: usize;

        /// Store the arguments in the slots that follow the receiver.
        ///
        /// # Safety
        /// `vm` must be live and have all these slots.
        unsafe fn store(self, vm: *mut ffi::WrenVM) -> WrenResult<()>;
    }
}

macro_rules! tuples {
    ($($count:literal: $($name:ident $index:tt)*;)*) => {
        $(impl<$($name: IntoWren),*> Args for ($($name,)*) {}

        impl<$($name: IntoWren),*> arguments::Store for ($($name,)*) {
            const COUNT: usize = $count;

            unsafe fn store(self, _vm: *mut ffi::WrenVM) -> WrenResult<()> {
                // SAFETY: the caller made these slots.
                $(self.$index.into_wren(unsafe { Out::new(_vm, $index + 1, $count + 1) })?;)*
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
    ($($count:literal: $($name:ident $index:tt)*;)*) => {
        $(/// A list.
        impl<$($name: IntoWren),*> IntoWren for ($($name,)*) {
            fn into_wren(self, out: Out<'_>) -> WrenResult<()> {
                let (list, element) = (out.scratch, out.scratch + 1);
                out.vm.set_slot_new_list(list);
                $(
                    self.$index.into_wren(out.element(element))?;
                    out.vm.insert_in_list(list, $index, element)?;
                )*
                out.finish(list)
            }
        })*
    };
}

tuple_lists! {
    1: A 0;
    2: A 0 B 1;
    3: A 0 B 1 C 2;
    4: A 0 B 1 C 2 D 3;
    5: A 0 B 1 C 2 D 3 E 4;
    6: A 0 B 1 C 2 D 3 E 4 F 5;
    7: A 0 B 1 C 2 D 3 E 4 F 5 G 6;
    8: A 0 B 1 C 2 D 3 E 4 F 5 G 6 H 7;
}
