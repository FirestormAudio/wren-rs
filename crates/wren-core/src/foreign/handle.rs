//! Keeping Wren values, and calling them.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt;
use std::ptr;
use std::rc::Rc;

use crate::error::WrenResult;
use crate::vm::{ffi, handle_table, CWrenVm};

use super::{is_signature, new_call_handle, parameter_count, Args, Value, WrenSlotApi};

/// The handles of a VM that release themselves. It can outlive the VM.
pub(crate) struct HandleTable {
    /// Null when the VM is gone.
    vm: Cell<*mut ffi::WrenVM>,
    live: RefCell<HashSet<*mut ffi::WrenHandle>>,
    /// The call handles for `call()`, `call(_)` and so on.
    calls: RefCell<Vec<*mut ffi::WrenHandle>>,
}

impl HandleTable {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            vm: Cell::new(ptr::null_mut()),
            live: RefCell::default(),
            calls: RefCell::default(),
        })
    }

    pub(crate) fn open(&self, vm: *mut ffi::WrenVM) {
        self.vm.set(vm);
    }

    /// Release all handles, as the VM is about to be freed.
    pub(crate) fn close(&self) {
        let vm = self.vm.replace(ptr::null_mut());
        let live = self.live.take();
        for handle in live.into_iter().chain(self.calls.take()) {
            // SAFETY: the VM is still live, and nothing else releases these.
            unsafe { ffi::wrenReleaseHandle(vm, handle) };
        }
    }
}

/// Keeps a Wren value alive.
///
/// It can be stored anywhere, also in a foreign object, and releases itself. A
/// handle of a VM that is gone can be dropped, but not used.
#[derive(Clone)]
pub struct Handle(Rc<Shared>);

struct Shared {
    table: Rc<HandleTable>,
    raw: *mut ffi::WrenHandle,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let vm = self.table.vm.get();
        if !vm.is_null() && self.table.live.borrow_mut().remove(&self.raw) {
            // SAFETY: the VM is live, and the handle was not released before.
            // This is allowed during a garbage collection.
            unsafe { ffi::wrenReleaseHandle(vm, self.raw) };
        }
    }
}

impl Handle {
    /// # Safety
    /// `vm` must be the live VM of a [`CWrenVm`], and `value` a reachable value
    /// of it.
    pub(super) unsafe fn new(vm: *mut ffi::WrenVM, value: u64) -> Self {
        let (table, raw) = unsafe { (handle_table(vm).clone(), ffi::shimNewHandle(vm, value)) };
        table.live.borrow_mut().insert(raw);
        Self(Rc::new(Shared { table, raw }))
    }

    /// The value, or an error if it is not from `vm`.
    ///
    /// # Safety
    /// `vm` must be the live VM of a [`CWrenVm`].
    pub(super) unsafe fn raw(&self, vm: *mut ffi::WrenVM) -> WrenResult<u64> {
        if self.0.table.vm.get() != vm {
            return Err("The handle belongs to another VM.".into());
        }
        // SAFETY: the VM is live, so the handle is too.
        Ok(unsafe { ffi::shimHandleValue(self.0.raw) })
    }

    /// The value.
    ///
    /// The VM can't be used as long as the value is, because that could change
    /// or free it.
    ///
    /// ```compile_fail,E0499
    /// use wren_core::foreign::Handle;
    /// use wren_core::CWrenVm;
    ///
    /// fn read(vm: &mut CWrenVm, name: &Handle) {
    ///     let text: &str = name.get(vm).unwrap().to().unwrap();
    ///     vm.interpret("main", "System.gc()").unwrap();
    ///     println!("{text}");
    /// }
    /// ```
    pub fn get<'a>(&'a self, vm: &'a mut CWrenVm) -> WrenResult<Value<'a>> {
        let vm = vm.raw();
        // SAFETY: the VM is live. While it and the handle are borrowed, nothing
        // can run code in it or release the handle.
        unsafe { Ok(Value::new(vm, self.raw(vm)?)) }
    }

    /// Call a method of the value. `signature` is its name with a `_` for each
    /// argument, such as `join(_)`, `count` or `[_]=(_)`.
    pub fn invoke<'a, A: Args>(
        &self,
        vm: &'a mut CWrenVm,
        signature: &str,
        args: A,
    ) -> WrenResult<Value<'a>> {
        if !is_signature(signature) {
            return Err(format!("{signature:?} is not the signature of a method.").into());
        }
        let expected = parameter_count(signature);
        if expected != A::COUNT {
            let message = format!("{signature} has {expected} parameters, not {}.", A::COUNT);
            return Err(message.into());
        }
        // SAFETY: the VM is live, and the signature is valid. There are fewer
        // arguments than there can be parameters.
        let method = unsafe { new_call_handle(vm.raw(), signature) };
        if method.is_null() {
            return Err("There are too many different methods.".into());
        }
        // SAFETY: the handle was just created, and is not used again.
        unsafe {
            let result = self.call_method(vm, method, args);
            ffi::wrenReleaseHandle(vm.raw(), method);
            result?;
            Ok(vm.result())
        }
    }

    /// Leaves the result in slot 0.
    ///
    /// # Safety
    /// `method` must be a call handle of `vm` with as many parameters as `args`.
    unsafe fn call_method<A: Args>(
        &self,
        vm: &mut CWrenVm,
        method: *mut ffi::WrenHandle,
        args: A,
    ) -> WrenResult<()> {
        // SAFETY: the VM is live, and the slots are created first.
        unsafe {
            let receiver = self.raw(vm.raw())?;
            vm.ensure_slots(A::COUNT + 1);
            ffi::shimSetSlotValue(vm.raw(), 0, receiver);
            args.store(vm.raw())?;
            WrenSlotApi::call(vm, method)?;
        }
        if vm.get_slot_count() == 0 {
            return Err("The function yielded instead of returning.".into());
        }
        Ok(())
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Handle({:p})", self.0.raw)
    }
}

/// Keeps a Wren function alive, like a [`Handle`].
#[derive(Clone, Debug)]
pub struct Function(pub(super) Handle);

impl Function {
    /// The handle of the function.
    pub fn handle(&self) -> &Handle {
        &self.0
    }

    /// Call the function.
    ///
    /// This is not possible in a foreign method, because the C VM can't be
    /// entered again.
    ///
    /// ```
    /// use wren_core::foreign::Function;
    /// use wren_core::CWrenVm;
    ///
    /// let mut vm = CWrenVm::new(|text| print!("{text}"));
    /// vm.interpret("main", "var area = Fn.new {|width, height| width * height }")?;
    /// let area: Function = vm.variable("main", "area")?.to()?;
    /// let size: f64 = area.call(&mut vm, (3, 4.5))?.to()?;
    /// assert_eq!(size, 13.5);
    /// # Ok::<(), wren_core::WrenError>(())
    /// ```
    pub fn call<'a, A: Args>(&self, vm: &'a mut CWrenVm, args: A) -> WrenResult<Value<'a>> {
        // SAFETY: the VM is live, and the handle has the right parameters.
        unsafe {
            let raw = vm.raw();
            // Before storing something in the table of that VM.
            self.0.raw(raw)?;
            let method = call_handle(raw, A::COUNT);
            self.0.call_method(vm, method, args)?;
            Ok(vm.result())
        }
    }
}

/// The call handle for the method `call` with `count` parameters.
///
/// # Safety
/// `vm` must be the live VM of a [`CWrenVm`].
unsafe fn call_handle(vm: *mut ffi::WrenVM, count: usize) -> *mut ffi::WrenHandle {
    let table = unsafe { handle_table(vm) };
    loop {
        // Not borrowed while creating a handle, which can run finalizers.
        let known = table.calls.borrow().len();
        if known > count {
            return table.calls.borrow()[count];
        }
        let signature = format!("call({})\0", vec!["_"; known].join(","));
        // SAFETY: the signature is NUL-terminated.
        let handle = unsafe { ffi::wrenMakeCallHandle(vm, signature.as_ptr().cast()) };
        table.calls.borrow_mut().push(handle);
    }
}
