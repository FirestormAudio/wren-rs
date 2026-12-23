//! Foreign classes, and calls of their methods.

use alloc::borrow::Cow;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::any::{Any, TypeId};
use core::cell::{Cell, Ref, RefCell, RefMut};
use core::marker::PhantomData;
use core::mem::take;
use core::ptr::fn_addr_eq;

use hashbrown::HashMap;

use super::value::{argument_error, some, Mismatch};
use super::{FromWren, IntoWren, Value};
use crate::error::{Error, WrenResult};
use crate::heap::{self, Closure, Foreign};
use crate::value::{Id, Value as Raw};
use crate::vm::{ForeignMethod, Raised, Vm};

/// A Rust type whose objects Wren code can use.
///
/// `#[derive(WrenForeign)]` implements it. This is what that does:
///
/// ```
/// use wren_vm::{Bindings, Call, Class, Config, Error, Ref, Vm, WrenForeign};
///
/// struct Point { x: f64 }
///
/// impl WrenForeign for Point {
///     const MODULE: &'static str = "shapes";
///     const NAME: &'static str = "Point";
///     const CONSTRUCTOR: &'static str = "new(x)";
///
///     fn construct(call: &Call<'_>) -> Result<Self, Error> {
///         Ok(Self { x: call.arg(1)? })
///     }
///
///     fn bind(class: &mut Class<'_>) {
///         class.method("x", |call| {
///             let x = call.arg::<Ref<Self>>(0)?.x;
///             call.returns(x)
///         });
///     }
/// }
///
/// let bindings = Bindings::new().add::<Point>();
/// let mut vm = Vm::new(Config { bindings, ..Config::default() });
/// vm.interpret("main", "import \"shapes\" for Point\nvar x = Point.new(3).x")?;
/// assert_eq!(vm.variable("main", "x")?.to::<f64>()?, 3.0);
/// # Ok::<(), Error>(())
/// ```
pub trait WrenForeign: Sized + 'static {
    /// The module that declares the class.
    const MODULE: &'static str;
    /// The name of the class in Wren.
    const NAME: &'static str;
    /// The signature of the constructor with the names of its parameters. It is
    /// empty if scripts can't create objects.
    const CONSTRUCTOR: &'static str;

    /// Create an object with the arguments of the constructor.
    fn construct(call: &Call<'_>) -> Result<Self, Error>;

    /// Add the methods to `class`.
    fn bind(class: &mut Class<'_>);
}

/// A foreign method that can't call Wren.
pub(crate) type MethodFn = for<'a> fn(Call<'a>) -> Result<Returned<'a>, Error>;
/// A foreign method that can.
pub(crate) type VmMethodFn = for<'a> fn(VmCall<'a>) -> Result<Returned<'a>, Error>;
type ClosureFn = dyn for<'a> Fn(Call<'a>) -> Result<Returned<'a>, Error>;

/// What a function of the VM calls for a foreign method.
#[derive(Clone, Copy)]
pub(crate) enum ForeignBody {
    /// For a module of the VM.
    BuiltIn(ForeignMethod),
    /// Can't call Wren. The interpreter calls it directly where that is frequent.
    Plain(MethodFn),
    /// Index in [`Bindings::closures`].
    Closure(u32),
    Vm(VmMethodFn),
    /// Creates an object of the class with this index in [`Bindings::classes`].
    Construct(u32),
}

impl ForeignBody {
    /// Whether both do the same. This can be wrong for two that are the same.
    pub(crate) fn is_same(self, other: Self) -> bool {
        match (self, other) {
            (Self::BuiltIn(a), Self::BuiltIn(b)) => fn_addr_eq(a, b),
            (Self::Plain(a), Self::Plain(b)) => fn_addr_eq(a, b),
            (Self::Vm(a), Self::Vm(b)) => fn_addr_eq(a, b),
            (Self::Closure(a), Self::Closure(b)) | (Self::Construct(a), Self::Construct(b)) => {
                a == b
            }
            _ => false,
        }
    }
}

/// The foreign classes that Wren code can declare. See
/// [`Config::bindings`](crate::Config::bindings).
#[derive(Default)]
pub struct Bindings {
    classes: Vec<Binding>,
    types: HashMap<TypeId, TypeBinding>,
    closures: Vec<Rc<ClosureFn>>,
}

struct Binding {
    module: String,
    name: String,
    constructor: Option<Constructor>,
    methods: Vec<MethodBinding>,
}

/// The class of a Rust type.
struct TypeBinding {
    /// Index in [`Bindings::classes`].
    class: u32,
    /// Where the variable with the class is, once that is known.
    variable: Cell<Option<u32>>,
}

struct Constructor {
    declaration: &'static str,
    construct: fn(&Call<'_>) -> Result<Rc<dyn Any>, Error>,
}

struct MethodBinding {
    is_static: bool,
    signature: Cow<'static, str>,
    declaration: Cow<'static, str>,
    method: ForeignBody,
}

impl Bindings {
    /// No classes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add the class of a Rust type.
    pub fn add<T: WrenForeign>(mut self) -> Self {
        let class = self.find_or_add(T::MODULE, T::NAME);
        // Without a declared constructor, a script can still write its own.
        self.classes[class].constructor = Some(Constructor {
            declaration: T::CONSTRUCTOR,
            construct: |call| Ok(Rc::new(RefCell::new(T::construct(call)?))),
        });
        let variable = Cell::default();
        self.types.insert(
            TypeId::of::<T>(),
            TypeBinding {
                class: class as u32,
                variable,
            },
        );
        T::bind(&mut Class {
            bindings: &mut self,
            class,
        });
        self
    }

    /// A class whose methods are closures. Scripts can't create objects of it.
    ///
    /// ```
    /// use std::{cell::Cell, rc::Rc};
    /// use wren_vm::{Bindings, Config, Error, Vm};
    ///
    /// let led = Rc::new(Cell::new(0));
    /// let state = led.clone();
    /// let mut bindings = Bindings::new();
    /// bindings.class("board", "Led").static_method("on(_)", move |call| {
    ///     state.set(call.arg(1)?);
    ///     call.returns(())
    /// });
    /// let mut vm = Vm::new(Config { bindings, ..Config::default() });
    /// vm.interpret("main", "import \"board\" for Led\nLed.on(3)")?;
    /// assert_eq!(led.get(), 3);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn class(&mut self, module: &str, name: &str) -> Class<'_> {
        let class = self.find_or_add(module, name);
        Class {
            bindings: self,
            class,
        }
    }

    fn find(&self, module: &str, name: &str) -> Option<usize> {
        let mut classes = self.classes.iter();
        classes.position(|it| it.module == module && it.name == name)
    }

    fn find_or_add(&mut self, module: &str, name: &str) -> usize {
        self.find(module, name).unwrap_or_else(|| {
            self.classes.push(Binding {
                module: module.into(),
                name: name.into(),
                constructor: None,
                methods: Vec::new(),
            });
            self.classes.len() - 1
        })
    }

    /// Source code that declares all classes of a module, if there are any.
    pub(crate) fn declarations(&self, module: &str) -> Option<String> {
        let classes = self.classes.iter().filter(|it| it.module == module);
        let code: Vec<_> = classes.map(Binding::declaration).collect();
        (!code.is_empty()).then(|| code.join("\n"))
    }
}

impl Binding {
    fn declaration(&self) -> String {
        let mut code = format!("foreign class {} {{\n", self.name);
        let constructor = self.constructor.as_ref().map(|it| it.declaration);
        if let Some(constructor) = constructor.filter(|it| !it.is_empty()) {
            code.extend(["    construct ", constructor, " {}\n"]);
        }
        for method in &self.methods {
            let prefix = if method.is_static { "static " } else { "" };
            code.extend(["    foreign ", prefix, &method.declaration, "\n"]);
        }
        code + "}"
    }
}

/// The declaration of the class `T` in Wren.
pub fn declaration<T: WrenForeign>() -> String {
    Bindings::new().add::<T>().classes[0].declaration()
}

/// Adds methods to a foreign class. If there already is one with the same
/// signature, the new one replaces it.
pub struct Class<'a> {
    bindings: &'a mut Bindings,
    class: usize,
}

impl Class<'_> {
    /// Add a method. The signature is its name with a `_` for each argument, such
    /// as `add(_)`, `count` or `[_]=(_)`.
    pub fn method(
        &mut self,
        signature: &str,
        body: impl for<'a> Fn(Call<'a>) -> Result<Returned<'a>, Error> + 'static,
    ) -> &mut Self {
        self.closure(false, signature, Rc::new(body));
        self
    }

    /// Add a static method. Argument 0 is the class then.
    pub fn static_method(
        &mut self,
        signature: &str,
        body: impl for<'a> Fn(Call<'a>) -> Result<Returned<'a>, Error> + 'static,
    ) -> &mut Self {
        self.closure(true, signature, Rc::new(body));
        self
    }

    fn closure(&mut self, is_static: bool, signature: &str, body: Rc<ClosureFn>) {
        let index = self.bindings.closures.len() as u32;
        self.bindings.closures.push(body);
        self.bind(MethodBinding {
            is_static,
            signature: String::from(signature).into(),
            declaration: with_parameters(signature).into(),
            method: ForeignBody::Closure(index),
        });
    }

    /// `declaration` is the signature with the names of the parameters.
    #[doc(hidden)]
    pub fn bind_method(
        &mut self,
        is_static: bool,
        signature: &'static str,
        declaration: &'static str,
        body: MethodFn,
    ) {
        self.bind(MethodBinding {
            is_static,
            signature: signature.into(),
            declaration: declaration.into(),
            method: ForeignBody::Plain(body),
        });
    }

    /// The same for a method with a `&mut Vm` parameter.
    #[doc(hidden)]
    pub fn bind_vm_method(
        &mut self,
        is_static: bool,
        signature: &'static str,
        declaration: &'static str,
        body: VmMethodFn,
    ) {
        self.bind(MethodBinding {
            is_static,
            signature: signature.into(),
            declaration: declaration.into(),
            method: ForeignBody::Vm(body),
        });
    }

    fn bind(&mut self, method: MethodBinding) {
        let methods = &mut self.bindings.classes[self.class].methods;
        let known = methods.iter_mut().find(|known| {
            known.is_static == method.is_static && known.signature == method.signature
        });
        match known {
            Some(known) => *known = method,
            None => methods.push(method),
        }
    }
}

/// The signature with a name for each parameter: `set(a1,a2)` for `set(_,_)`.
fn with_parameters(signature: &str) -> String {
    let start = signature.find(['(', '[']).unwrap_or(signature.len());
    let (name, parameters) = signature.split_at(start);
    let mut declaration = String::from(name);
    let mut count = 0_u32;
    for character in parameters.chars() {
        if character == '_' {
            count += 1;
            declaration.extend(["a", &count.to_string()]);
        } else {
            declaration.push(character);
        }
    }
    declaration
}

/// A call of a foreign method: the receiver and the arguments.
pub struct Call<'a> {
    vm: &'a mut Vm,
    values: &'a [Raw],
}

/// Proves that a call has a result. It can't be kept.
pub struct Returned<'a>(Raw, PhantomData<&'a mut Vm>);

impl Returned<'_> {
    #[inline(always)]
    pub(crate) fn value(self) -> Raw {
        self.0
    }
}

impl<'a> Call<'a> {
    #[inline(always)]
    pub(crate) fn new(vm: &'a mut Vm, values: &'a [Raw]) -> Self {
        Self { vm, values }
    }

    /// The VM, for reading values and the program's state.
    pub fn vm(&self) -> &Vm {
        self.vm
    }

    /// An argument. They start at 1, and 0 is the receiver.
    #[inline]
    pub fn arg<'b, T: FromWren<'b>>(&'b self, index: usize) -> Result<T, Error> {
        argument(self.vm, self.values, index)
    }

    /// An object that can be borrowed independently of the call.
    #[doc(hidden)]
    #[inline]
    pub fn shared<T: WrenForeign>(&self, index: usize) -> Result<Shared<T>, Error> {
        Shared::new(self.vm, self.values, index)
    }

    /// A copy of the bytes of a string.
    #[doc(hidden)]
    pub fn bytes(&self, index: usize) -> Result<Vec<u8>, Error> {
        self.arg::<&[u8]>(index).map(<[u8]>::to_vec)
    }

    /// Return a value to Wren.
    #[inline]
    pub fn returns(self, value: impl IntoWren) -> Result<Returned<'a>, Error> {
        Ok(Returned(self.vm.convert(value)?, PhantomData))
    }

    /// Return the receiver. This is what methods without a result do.
    #[inline]
    pub fn returns_this(self) -> Result<Returned<'a>, Error> {
        Ok(Returned(self.values[0], PhantomData))
    }
}

/// A call of a foreign method that can call Wren.
pub struct VmCall<'a> {
    vm: &'a mut Vm,
    /// The stack slot of the receiver.
    first: usize,
    /// Of the receiver and the arguments.
    count: usize,
}

impl<'a> VmCall<'a> {
    #[inline(always)]
    pub(super) fn new(vm: &'a mut Vm, first: usize, count: usize) -> Self {
        Self { vm, first, count }
    }

    /// The method can put another VM here, which has other slots.
    #[inline]
    fn values(&self) -> &[Raw] {
        let slots = self.vm.stack.get(self.first..self.first + self.count);
        slots.unwrap_or_default()
    }

    /// The VM, for calling Wren.
    #[inline]
    pub fn vm(&mut self) -> &mut Vm {
        self.vm
    }

    /// See [`Call::arg`].
    #[inline]
    pub fn arg<'b, T: FromWren<'b>>(&'b self, index: usize) -> Result<T, Error> {
        argument(self.vm, self.values(), index)
    }

    /// See [`Call::shared`].
    #[inline]
    pub fn shared<T: WrenForeign>(&self, index: usize) -> Result<Shared<T>, Error> {
        Shared::new(self.vm, self.values(), index)
    }

    /// See [`Call::bytes`].
    pub fn bytes(&self, index: usize) -> Result<Vec<u8>, Error> {
        self.arg::<&[u8]>(index).map(<[u8]>::to_vec)
    }

    /// See [`Call::returns`].
    #[inline]
    pub fn returns(self, value: impl IntoWren) -> Result<Returned<'a>, Error> {
        Ok(Returned(self.vm.convert(value)?, PhantomData))
    }

    /// See [`Call::returns_this`].
    #[inline]
    pub fn returns_this(self) -> Result<Returned<'a>, Error> {
        let this = self.values().first().copied();
        Ok(Returned(this.unwrap_or_default(), PhantomData))
    }
}

#[inline]
fn argument<'a, T: FromWren<'a>>(vm: &'a Vm, values: &[Raw], index: usize) -> Result<T, Error> {
    some(values.get(index))
        .and_then(|&raw| T::from_wren(Value::new(vm, raw)))
        .map_err(|reason| argument_error::<T>(index, reason))
}

/// A foreign object that can be borrowed independently of the VM.
pub struct Shared<T>(Rc<RefCell<T>>);

impl<T: WrenForeign> Shared<T> {
    #[inline]
    fn new(vm: &Vm, values: &[Raw], index: usize) -> Result<Self, Error> {
        let object = values.get(index).and_then(|raw| raw.as_object::<Foreign>());
        let data = object.and_then(|id| vm.heap.foreign(id).data.clone());
        match data.map(Rc::downcast) {
            Some(Ok(cell)) => Ok(Self(cell)),
            _ => Err(argument_error::<Ref<'_, T>>(
                index,
                Mismatch::Class(T::NAME),
            )),
        }
    }

    /// Borrow the object.
    #[inline]
    pub fn borrow(&self) -> Result<Ref<'_, T>, Error> {
        self.0.try_borrow().map_err(|_| in_use::<T>())
    }

    /// Borrow the object mutably.
    #[inline]
    pub fn borrow_mut(&self) -> Result<RefMut<'_, T>, Error> {
        self.0.try_borrow_mut().map_err(|_| in_use::<T>())
    }
}

#[cold]
fn in_use<T: WrenForeign>() -> Error {
    Mismatch::InUse(T::NAME).error::<Ref<'_, T>>("")
}

impl Vm {
    /// The cell with the `T` that a foreign object holds.
    #[inline]
    pub(crate) fn foreign_cell<T: 'static>(&self, object: Raw) -> Option<&RefCell<T>> {
        let object = self.heap.foreign(object.as_object()?);
        object.data.as_deref()?.downcast_ref()
    }

    /// Call a foreign method, or create a foreign object, for the function `closure`.
    /// The receiver and the arguments are its first slots, which start at `base`.
    pub(crate) fn call_foreign_body(
        &mut self,
        body: u32,
        closure: Id<Closure>,
        base: u32,
        args: u8,
    ) -> Result<Raw, Raised> {
        let body = self.program.foreign_methods[body as usize];
        if let ForeignBody::Vm(method) = body {
            return self.call_foreign_with_vm(method, closure, base, args);
        }
        // It can use the rest of the VM.
        let stack = take(&mut self.stack);
        let first = base as usize;
        let values = &stack[first..=first + usize::from(args)];
        let result = match body {
            ForeignBody::BuiltIn(method) => method(self, values),
            ForeignBody::Plain(method) => {
                let result = method(Call::new(self, values)).map(Returned::value);
                result.map_err(|error| self.raise_error(error))
            }
            ForeignBody::Closure(index) => {
                let closure = self.host.bindings.closures[index as usize].clone();
                let result = closure(Call::new(self, values)).map(Returned::value);
                result.map_err(|error| self.raise_error(error))
            }
            ForeignBody::Construct(class) => self.construct(class, values),
            ForeignBody::Vm(_) => unreachable!("it was called above"),
        };
        self.stack = stack;
        result
    }

    /// The binding of the foreign class with this name in the module of the
    /// function `outer`.
    pub(crate) fn find_bound_class(&self, outer: Id<Closure>, name: Raw) -> Option<u32> {
        let module = &self.program.modules[self.module_of(outer)].name;
        let class = self
            .host
            .bindings
            .find(module.as_deref()?, &self.text(name))?;
        Some(class as u32)
    }

    /// The foreign method of a class in the module of the function `outer`.
    pub(crate) fn find_bound_method(
        &self,
        outer: Id<Closure>,
        class: Raw,
        is_static: bool,
        signature: &str,
    ) -> Option<ForeignBody> {
        let class = self.find_bound_class(outer, class)? as usize;
        let mut methods = self.host.bindings.classes[class].methods.iter();
        let method = methods.find(|it| it.is_static == is_static && it.signature == signature)?;
        Some(method.method)
    }

    /// Create an object for its constructor. `class` is its index in the bindings.
    fn construct(&mut self, class: u32, values: &[Raw]) -> Result<Raw, Raised> {
        let binding = &self.host.bindings.classes[class as usize];
        let result = match &binding.constructor {
            Some(constructor) => (constructor.construct)(&Call::new(self, values)),
            None => Err(no_constructor(&binding.name)),
        };
        match result {
            Ok(data) => {
                let (class, data) = (values[0].as_object(), Some(data));
                let object = self.allocate(|heap| heap.try_new_foreign(Foreign { class, data }));
                object
                    .map(Raw::from)
                    .map_err(|error| self.raise_error(error))
            }
            Err(error) => Err(self.raise_error(error)),
        }
    }

    /// The class for new objects of a Rust type.
    pub(super) fn class_of_type<T: WrenForeign>(&self) -> Result<Id<heap::Class>, Error> {
        let Some(binding) = self.host.bindings.types.get(&TypeId::of::<T>()) else {
            return Err(format!("There is no binding of {}.", T::NAME).into());
        };
        let variable = match binding.variable.get() {
            Some(variable) => variable,
            None => self.find_class_variable::<T>(binding)?,
        };
        // Scripts can change the variable.
        let class = self.program.globals[variable as usize].as_object();
        let allocate = class.and_then(|class| self.heap.class(class).allocate);
        let body = allocate.map(|index| self.program.foreign_methods[index as usize]);
        match (class, body) {
            (Some(class), Some(ForeignBody::Construct(found))) if found == binding.class => {
                Ok(class)
            }
            _ => Err(format!("{} is not bound to a foreign class.", T::NAME).into()),
        }
    }

    #[cold]
    fn find_class_variable<T: WrenForeign>(&self, binding: &TypeBinding) -> Result<u32, Error> {
        // For the error if there is none.
        self.variable(T::MODULE, T::NAME)?;
        let module = self.program.find_module(Some(T::MODULE));
        let variable = module.and_then(|module| self.program.variable_slot(module, T::NAME));
        binding.variable.set(variable);
        Ok(variable.unwrap_or_default())
    }
}

#[cold]
fn no_constructor(class: &str) -> Error {
    format!("{class} has no constructor.").into()
}

/// The items that the derive macro uses if there is no `#[wren(constructor)]`.
/// Otherwise, `#[wren_methods]` defines inherent items with these names, and Rust
/// prefers those over the ones from a trait.
pub trait DefaultConstructor: Default {
    /// See [`WrenForeign::CONSTRUCTOR`].
    const __WREN_CONSTRUCTOR: &'static str = "new()";

    /// See [`WrenForeign::construct`].
    fn __wren_construct(_call: &Call<'_>) -> WrenResult<Self> {
        Ok(Self::default())
    }
}

impl<T: Default> DefaultConstructor for T {}

/// The same for classes whose objects only Rust creates.
pub trait NoConstructor: WrenForeign {
    /// See [`WrenForeign::CONSTRUCTOR`].
    const __WREN_CONSTRUCTOR: &'static str = "";

    /// See [`WrenForeign::construct`].
    fn __wren_construct(_call: &Call<'_>) -> WrenResult<Self> {
        Err(no_constructor(Self::NAME))
    }
}

impl<T: WrenForeign> NoConstructor for T {}

/// The same for the methods in `#[wren_methods]`.
pub trait NoMethods {
    /// See [`WrenForeign::bind`].
    fn __wren_methods(_class: &mut Class<'_>) {}
}

impl<T: WrenForeign> NoMethods for T {}

/// What a constructor may return.
pub trait Constructed<T> {
    /// The object or the error.
    fn constructed(self) -> WrenResult<T>;
}

impl<T: WrenForeign> Constructed<T> for T {
    fn constructed(self) -> WrenResult<T> {
        Ok(self)
    }
}

impl<T, E: Into<Error>> Constructed<T> for Result<T, E> {
    fn constructed(self) -> WrenResult<T> {
        self.map_err(Into::into)
    }
}

/// More items of a foreign class, which are different for each VM. This one needs
/// none.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_foreign_class {
    ($type:ident) => {};
    ($type:ident, wren_allocate) => {
        ::core::compile_error!(
            "`#[wren_allocate]` needs the C VM; implement `WrenForeign` instead"
        );
    };
}

/// More items of a class with `#[wren_methods]`.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_foreign_methods {
    ($type:ty) => {
        impl $type {
            /// The declaration of this class in Wren.
            pub fn to_wren() -> $crate::__private::String {
                $crate::__private::declaration::<Self>()
            }
        }
    };
}

/// A `&Vm` parameter.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_vm_argument {
    ($call:ident) => {
        $call.vm()
    };
}

/// Binds a method with a `&mut Vm` parameter.
#[doc(hidden)]
#[macro_export]
macro_rules! __wren_vm_method {
    ($class:ident, $($rest:tt)*) => {
        $class.bind_vm_method($($rest)*)
    };
}
