//! How Rust programs use the VM: foreign classes, values, and calls.
//!
//! What was read from the VM borrows it, and Wren code can only run while nothing
//! does. So no Rust code refers to something that a script changes, or that the
//! garbage collector frees. Handles are the exception. The collector knows them.

mod binding;
mod handle;
#[cfg(all(doctest, feature = "macros"))]
mod misuse;
mod nested;
mod output;
mod value;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::type_name;

use binding::VmMethodFn;
pub use binding::{Bindings, Call, Class, Returned, WrenForeign};
pub(crate) use binding::{ForeignBody, MethodFn};
use handle::HandleTable;
pub use handle::{Function, Handle};
use nested::{Control, NestedCall};
pub use nested::{Method, Signature};
pub use output::{Args, IntoWren, ListMut, MapMut, Out};
pub use value::{FromWren, Kind, List, Map, Mismatch, Value};

use crate::error::{Error, StackFrame};
use crate::heap::{Closure, Heap, Moves};
use crate::modules::Loaded;
use crate::value::{Id, Value as Raw};
use crate::vm::Vm;

pub mod private {
    //! What the code that `wren-macros` generates uses.

    pub use alloc::string::String;
    pub use core::cell::{Ref, RefMut};

    pub use super::binding::{
        declaration, Call, Class, Constructed, DefaultConstructor, NoConstructor, NoMethods,
        WrenForeign as Bind,
    };
    pub use crate::error::WrenResult;
    pub use crate::{
        __wren_foreign_class as foreign_class, __wren_foreign_methods as foreign_methods,
        __wren_vm_argument as vm_argument, __wren_vm_method as vm_method,
    };
}

/// What a VM needs for the program that uses it.
pub(crate) struct Host {
    bindings: Bindings,
    handles: Rc<HandleTable>,
    control: Control,
    /// The calls from Rust that are running, outermost first.
    nested: Vec<NestedCall>,
    /// Calls a method. See [`Vm::invoke`].
    stub: Id<Closure>,
    /// What the last fiber returned.
    pub(crate) result: Raw,
    /// If the error is from a call that a foreign method made, the functions that
    /// led to it there, and how many are missing in the middle.
    pub(crate) trace: (Vec<StackFrame>, usize),
    /// What the import has loaded that runs again because there was too little memory.
    pub(crate) loaded: Option<Loaded>,
    /// Something that is in use while garbage is collected.
    pub(crate) kept: Raw,
    #[cfg(any(feature = "budget", feature = "debugger"))]
    pub(crate) watch: crate::watch::Watch,
}

impl Host {
    pub(crate) fn new(bindings: Bindings, stub: Id<Closure>) -> Self {
        Self {
            bindings,
            handles: Rc::default(),
            control: Control::Idle,
            nested: Vec::new(),
            stub,
            result: Raw::NULL,
            trace: (Vec::new(), 0),
            loaded: None,
            kept: Raw::NULL,
            #[cfg(any(feature = "budget", feature = "debugger"))]
            watch: crate::watch::Watch::default(),
        }
    }

    /// Mark what Rust code uses.
    pub(crate) fn mark(&self, heap: &mut Heap) {
        heap.mark(self.stub.into());
        heap.mark(self.kept);
        for call in &self.nested {
            call.mark(heap);
        }
        self.handles.mark(heap);
    }

    /// Change what Rust code uses, if it is not [waiting](Self::is_waiting).
    pub(crate) fn change(&mut self, moves: &Moves<'_>) {
        moves.closure(&mut self.stub);
        moves.values([&mut self.kept, &mut self.result]);
        for call in &mut self.nested {
            call.change(moves);
        }
        self.handles.change(moves);
    }

    /// The source code for a module that has only bindings.
    pub(crate) fn declarations(&self, module: &str) -> Option<String> {
        self.bindings.declarations(module)
    }
}

impl Vm {
    /// A variable of a module.
    ///
    /// ```
    /// use wren_vm::{Config, Error, Vm};
    ///
    /// let mut vm = Vm::new(Config::default());
    /// vm.interpret("main", "var name = \"Wren\"")?;
    /// let name: &str = vm.variable("main", "name")?.to()?;
    /// assert_eq!(name, "Wren");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn variable(&self, module: &str, name: &str) -> Result<Value<'_>, Error> {
        let Some(index) = self.program.find_module(Some(module)) else {
            return Err(format!("There is no module '{module}'.").into());
        };
        match self.program.variable(index, name) {
            Some(raw) => Ok(Value::new(self, raw)),
            None => Err(format!("There is no variable '{name}' in module '{module}'.").into()),
        }
    }

    /// Create a value, and keep it alive with a handle.
    ///
    /// This fails if it needs more memory than
    /// [`Config::max_heap_size`](crate::Config::max_heap_size) allows. Values that
    /// neither scripts nor handles refer to are freed first.
    pub fn create(&mut self, value: impl IntoWren) -> Result<Handle, Error> {
        self.check_usable();
        self.collect_if_needed(Raw::NULL)?;
        let raw = self.convert(value)?;
        Ok(Handle::new(&self.host.handles, raw))
    }

    /// Change a list.
    pub fn list_mut(&mut self, list: &Handle) -> Result<ListMut<'_>, Error> {
        self.check_usable();
        let list = list.get(self)?.to::<List<'_>>()?.id();
        Ok(ListMut::new(self, list))
    }

    /// Change a map.
    pub fn map_mut(&mut self, map: &Handle) -> Result<MapMut<'_>, Error> {
        self.check_usable();
        let map = map.get(self)?.to::<Map<'_>>()?.id();
        Ok(MapMut::new(self, map))
    }

    /// The data in [`Config::state`](crate::Config::state). An error if it has
    /// another type.
    ///
    /// The data can only be changed if it has cells, because foreign methods of
    /// several objects share it.
    pub fn state<T: 'static>(&self) -> Result<&T, Error> {
        let state = self.config.state.as_deref();
        state.and_then(|state| state.downcast_ref()).ok_or_else(|| {
            let message = format!("The state of the VM is not a {}.", type_name::<T>());
            Error::Foreign(message)
        })
    }
}
