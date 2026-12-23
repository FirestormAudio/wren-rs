//! What the code that `wren-macros` generates uses.

use std::cell::{Ref, RefCell, RefMut};
use std::marker::PhantomData;

use crate::error::{WrenError, WrenResult};
use crate::objects::ForeignMethodFn;
use crate::vm::ffi;

use super::{
    ForeignClassRegistry, ForeignMethodRegistry, FromWren, IntoWren, Mismatch, Out, Value,
    WrenForeign, WrenSlotApi,
};

/// A foreign class.
pub trait Bind: Sized + 'static {
    /// The module that declares the class.
    const MODULE: &'static str;
    /// The name of the class in Wren.
    const NAME: &'static str;
    /// The signature of the constructor with the names of its parameters. It is
    /// empty if scripts can't create objects.
    const CONSTRUCTOR: &'static str;

    /// Create an object with the arguments of the constructor.
    fn construct(call: &Call<'_>) -> WrenResult<Self>;

    /// Add the methods to `class`.
    fn bind(class: &mut Class<'_>);
}

/// The items that `Bind` uses if there is no `#[wren(constructor)]`. Otherwise,
/// `#[wren_methods]` defines inherent items with these names, and Rust prefers
/// those over the ones from a trait.
pub trait DefaultConstructor: Default {
    /// See [`Bind::CONSTRUCTOR`].
    const __WREN_CONSTRUCTOR: &'static str = "new()";

    /// See [`Bind::construct`].
    fn __wren_construct(_call: &Call<'_>) -> WrenResult<Self> {
        Ok(Self::default())
    }
}

impl<T: Default> DefaultConstructor for T {}

/// The same for classes whose objects only Rust creates.
pub trait NoConstructor: Bind {
    /// See [`Bind::CONSTRUCTOR`].
    const __WREN_CONSTRUCTOR: &'static str = "";

    /// See [`Bind::construct`].
    fn __wren_construct(_call: &Call<'_>) -> WrenResult<Self> {
        Err(format!("{} has no constructor.", Self::NAME).into())
    }
}

impl<T: Bind> NoConstructor for T {}

/// The same for the methods in `#[wren_methods]`.
pub trait NoMethods {
    /// See [`Bind::bind`].
    fn __wren_methods(_class: &mut Class<'_>) {}
}

impl<T: Bind> NoMethods for T {}

/// What a constructor may return.
pub trait Constructed<T> {
    /// The object or the error.
    fn constructed(self) -> WrenResult<T>;
}

impl<T: Bind> Constructed<T> for T {
    fn constructed(self) -> WrenResult<T> {
        Ok(self)
    }
}

impl<T, E: Into<WrenError>> Constructed<T> for Result<T, E> {
    fn constructed(self) -> WrenResult<T> {
        self.map_err(Into::into)
    }
}

/// The body of a foreign method.
pub type MethodFn = for<'a> fn(Call<'a>) -> WrenResult<Returned<'a>>;

/// Collects the methods of a foreign class.
pub struct Class<'a>(&'a mut dyn FnMut(Method));

struct Method {
    is_static: bool,
    signature: &'static str,
    declaration: &'static str,
    body: MethodFn,
}

impl Class<'_> {
    /// Add a method. `signature` is the one that Wren uses, such as `add(_)`, and
    /// `declaration` has the names of the parameters.
    pub fn bind_method(
        &mut self,
        is_static: bool,
        signature: &'static str,
        declaration: &'static str,
        body: MethodFn,
    ) {
        (self.0)(Method {
            is_static,
            signature,
            declaration,
            body,
        });
    }
}

/// Add the class `T` and its methods to the registries.
pub fn register<T: Bind + WrenForeign>(
    classes: &mut ForeignClassRegistry,
    methods: &mut ForeignMethodRegistry,
) {
    let (module, class) = (T::module_name(), T::class_name());
    classes.register_type::<T>(module, class);
    T::bind(&mut Class(&mut |method| {
        let body = ForeignMethodFn::Typed(TypedMethod(method.body));
        methods.register(module, class, method.is_static, method.signature, body);
    }));
}

/// The declaration of the class `T` in Wren.
pub fn declaration<T: Bind + WrenForeign>() -> String {
    let mut code = format!("foreign class {} {{\n", T::class_name());
    let constructor = T::constructor_signature();
    if !constructor.is_empty() {
        for part in ["    construct ", constructor, " {}\n"] {
            code.push_str(part);
        }
    }
    T::bind(&mut Class(&mut |method| {
        let prefix = if method.is_static { "static " } else { "" };
        for part in ["    foreign ", prefix, method.declaration, "\n"] {
            code.push_str(part);
        }
    }));
    code + "}"
}

/// Create a `T` for its constructor, whose arguments are in the slots.
pub fn allocate<T: Bind>(vm: &dyn WrenSlotApi) -> WrenResult<T> {
    with_call(vm, |call| T::construct(&call))
}

/// A foreign method from `#[wren_methods]`.
#[derive(Clone, Copy)]
pub struct TypedMethod(MethodFn);

impl TypedMethod {
    /// Call the method with the arguments in the slots.
    pub(crate) fn call(self, vm: &dyn WrenSlotApi) -> WrenResult<()> {
        with_call(vm, |call| self.run(call))
    }

    #[inline]
    pub(crate) fn run(self, call: Call<'_>) -> WrenResult<()> {
        (self.0)(call).map(|_| ())
    }

    pub(crate) fn address(self) -> *const () {
        self.0 as *const ()
    }
}

fn with_call<R>(vm: &dyn WrenSlotApi, body: impl FnOnce(Call<'_>) -> R) -> R {
    vm.ensure_slots(1);
    let count = vm.get_slot_count();
    let raw = vm.raw_vm();
    let _lent = vm.lend();
    // SAFETY: the slots exist, and nothing can change them until the call ends.
    body(unsafe { Call::new(raw, ffi::shimSlots(raw), count) })
}

/// A call of a foreign method: its receiver, arguments and result.
pub struct Call<'a> {
    vm: *mut ffi::WrenVM,
    /// The receiver and the arguments. They are only valid until the result is
    /// stored, which consumes this.
    slots: *const u64,
    count: usize,
    lifetime: PhantomData<&'a ()>,
}

impl<'a> Call<'a> {
    /// # Safety
    /// `vm` must be live and have `count` slots, at least one, that start at
    /// `slots`. During `'a`, only this may change slots or objects of the VM.
    pub(crate) unsafe fn new(vm: *mut ffi::WrenVM, slots: *const u64, count: usize) -> Self {
        Self {
            vm,
            slots,
            count,
            lifetime: PhantomData,
        }
    }

    fn convert<T>(
        &self,
        index: usize,
        convert: impl FnOnce(Value<'a>) -> Result<T, Mismatch>,
    ) -> Result<T, Mismatch> {
        if index >= self.count {
            return Err(Mismatch::Type);
        }
        // SAFETY: the slot exists, and stays as it is until all that was borrowed
        // from it is gone. A result replaces only the receiver, at the end.
        let value = unsafe { Value::new(self.vm, *self.slots.add(index)) };
        convert(value)
    }

    /// An argument. They start at 1, and 0 is the receiver.
    pub fn arg<'b, T: FromWren<'b>>(&'b self, index: usize) -> WrenResult<T> {
        self.convert(index, T::from_wren)
            .map_err(|reason| argument_error::<T>(index, reason))
    }

    /// A copy of the bytes of a string.
    pub fn bytes(&self, index: usize) -> WrenResult<Vec<u8>> {
        self.arg::<&[u8]>(index).map(<[u8]>::to_vec)
    }

    /// An object that can stay borrowed until the result is stored.
    pub fn shared<T: WrenForeign>(&self, index: usize) -> WrenResult<Shared<'a, T>> {
        self.convert(index, Value::cell)
            .map(Shared)
            .map_err(|reason| argument_error::<Ref<'_, T>>(index, reason))
    }

    /// Store the result.
    pub fn returns(self, value: impl IntoWren) -> WrenResult<Returned<'a>> {
        // SAFETY: the receiver has a slot, and those after the arguments are free.
        value.into_wren(unsafe { Out::new(self.vm, 0, self.count) })?;
        Ok(Returned(PhantomData))
    }

    /// Return the receiver, which Wren code sees as the result of a method that
    /// has none.
    pub fn returns_this(self) -> WrenResult<Returned<'a>> {
        Ok(Returned(PhantomData))
    }
}

#[cold]
fn argument_error<'a, T: FromWren<'a>>(index: usize, reason: Mismatch) -> WrenError {
    match index {
        0 => reason.error::<T>("The receiver"),
        _ => reason.error::<T>(&format!("Argument {index}")),
    }
}

/// Proves that a call has a result.
pub struct Returned<'a>(PhantomData<&'a mut ()>);

/// See [`Call::shared`].
pub struct Shared<'a, T>(&'a RefCell<T>);

impl<T: WrenForeign> Shared<'_, T> {
    /// Borrow the object.
    pub fn borrow(&self) -> WrenResult<Ref<'_, T>> {
        let object = self.0.try_borrow();
        object.map_err(|_| in_use::<T>())
    }

    /// Borrow the object mutably.
    pub fn borrow_mut(&self) -> WrenResult<RefMut<'_, T>> {
        let object = self.0.try_borrow_mut();
        object.map_err(|_| in_use::<T>())
    }
}

#[cold]
fn in_use<T: WrenForeign>() -> WrenError {
    Mismatch::InUse(T::class_name()).error::<Ref<'_, T>>("")
}

/// The items of a class that only the C VM needs.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_foreign_class {
    ($type:ident) => {
        impl $crate::foreign::WrenForeign for $type {
            fn allocate(vm: &dyn $crate::foreign::WrenSlotApi) -> $crate::WrenResult<Self> {
                $crate::__private::allocate(vm)
            }

            fn class_name() -> &'static str {
                <Self as $crate::__private::Bind>::NAME
            }

            fn module_name() -> &'static str {
                <Self as $crate::__private::Bind>::MODULE
            }

            fn constructor_signature() -> &'static str {
                <Self as $crate::__private::Bind>::CONSTRUCTOR
            }
        }

        $crate::__wren_foreign_class!($type, wren_allocate);
    };
    // The host implements `WrenForeign`.
    ($type:ident, wren_allocate) => {
        impl $type {
            /// Add the class to the registries, like `register` from
            /// `#[wren_methods]`.
            pub fn __register_base(
                class_registry: &mut $crate::foreign::ForeignClassRegistry,
                method_registry: &mut $crate::foreign::ForeignMethodRegistry,
            ) {
                $crate::__private::register::<Self>(class_registry, method_registry);
            }

            /// The declaration of the class in Wren, like `to_wren` from
            /// `#[wren_methods]`.
            pub fn __wren_declaration_base() -> $crate::__private::String {
                $crate::__private::declaration::<Self>()
            }
        }
    };
}

/// The items of a class with `#[wren_methods]` that only the C VM needs.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_foreign_methods {
    ($type:ty) => {
        impl $type {
            /// Add this class and its methods to the registries.
            pub fn register(
                class_registry: &mut $crate::foreign::ForeignClassRegistry,
                method_registry: &mut $crate::foreign::ForeignMethodRegistry,
            ) {
                $crate::__private::register::<Self>(class_registry, method_registry);
            }

            /// The declaration of this class in Wren.
            pub fn to_wren() -> $crate::__private::String {
                $crate::__private::declaration::<Self>()
            }
        }
    };
}

/// A `&Vm` or `&mut Vm` parameter.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_needs_rust_vm {
    ($($code:tt)*) => {
        ::core::compile_error!(
            "foreign methods can't use the C VM; a `Vm` parameter needs the crate `wren-vm`"
        )
    };
}
