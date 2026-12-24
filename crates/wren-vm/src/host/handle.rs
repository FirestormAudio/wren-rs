//! Keeping Wren values.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt;

use super::Value;
use crate::error::Error;
use crate::heap::{Heap, Moves};
use crate::value::Value as Raw;
use crate::vm::Vm;

/// The values that handles refer to. This can outlive the VM.
#[derive(Default)]
pub(crate) struct HandleTable(RefCell<Slots>);

#[derive(Default)]
struct Slots {
    /// Those that are not in use are null.
    values: Vec<Raw>,
    free: Vec<usize>,
}

impl HandleTable {
    fn insert(&self, value: Raw) -> usize {
        let Slots { values, free } = &mut *self.0.borrow_mut();
        if let Some(index) = free.pop() {
            values[index] = value;
            return index;
        }
        values.push(value);
        values.len() - 1
    }

    pub(crate) fn change(&self, moves: &Moves<'_>) {
        moves.values(&mut self.0.borrow_mut().values);
    }

    pub(crate) fn mark(&self, heap: &mut Heap) {
        for &value in &self.0.borrow().values {
            heap.mark(value);
        }
    }
}

/// Keeps a Wren value alive.
///
/// It can be stored anywhere, also in a foreign object, and releases itself. If its
/// VM is gone, it can still be dropped, but not used.
///
/// A handle in a foreign object can form a cycle, if the value refers to that
/// object. The memory is then only freed with the VM, or when the handle is dropped.
pub struct Handle {
    table: Rc<HandleTable>,
    index: usize,
}

impl Handle {
    pub(super) fn new(table: &Rc<HandleTable>, value: Raw) -> Self {
        Self {
            index: table.insert(value),
            table: table.clone(),
        }
    }

    /// The value, or an error if it is not from this VM.
    pub(super) fn raw(&self, vm: &Vm) -> Result<Raw, Error> {
        if Rc::ptr_eq(&self.table, &vm.host.handles) {
            Ok(self.table.0.borrow().values[self.index])
        } else {
            Err("The handle belongs to another VM.".into())
        }
    }

    /// The value.
    ///
    /// No Wren code can run as long as the value is in use, because that could
    /// change or free it.
    ///
    /// ```compile_fail,E0502
    /// use wren_vm::{Error, Handle, Vm};
    ///
    /// fn read(vm: &mut Vm, name: &Handle) -> Result<(), Error> {
    ///     let text: &str = name.get(vm)?.to()?;
    ///     vm.interpret("main", "System.gc()")?;
    ///     println!("{text}");
    ///     Ok(())
    /// }
    /// ```
    pub fn get<'a>(&self, vm: &'a Vm) -> Result<Value<'a>, Error> {
        Ok(Value::new(vm, self.raw(vm)?))
    }
}

/// Another handle of the same value.
impl Clone for Handle {
    fn clone(&self) -> Self {
        let value = self.table.0.borrow().values[self.index];
        Self::new(&self.table, value)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let mut slots = self.table.0.borrow_mut();
        slots.values[self.index] = Raw::NULL;
        slots.free.push(self.index);
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = self.table.0.borrow().values[self.index];
        f.debug_tuple("Handle").field(&value).finish()
    }
}

/// Keeps a Wren function alive, like a [`Handle`]. [`Vm::call`] calls it.
#[derive(Clone, Debug)]
pub struct Function(pub(super) Handle);

impl Function {
    /// The handle of the function.
    pub fn handle(&self) -> &Handle {
        &self.0
    }
}
