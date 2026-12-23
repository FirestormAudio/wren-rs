//! What must not compile. The compiler rejects each of these for the reason that
//! its error code stands for.

/// A string of the VM is still in use after a call:
/// ```compile_fail,E0502
/// # use wren_vm::prelude::*;
/// fn f(vm: &mut Vm, f: &Function, text: &Handle) -> Result<usize, Error> {
///     let text: &str = text.get(vm)?.to()?;
///     vm.call(f, ())?;
///     Ok(text.len())
/// }
/// ```
/// So is a result:
/// ```compile_fail,E0499
/// # use wren_vm::prelude::*;
/// fn f(vm: &mut Vm, f: &Function) -> Result<wren_vm::Kind, Error> {
///     let value = vm.call(f, ())?;
///     vm.call(f, ())?;
///     Ok(value.kind())
/// }
/// ```
/// Data in the state is borrowed during a call:
/// ```compile_fail,E0502
/// # use wren_vm::prelude::*;
/// # use std::cell::RefCell;
/// fn f(vm: &mut Vm, f: &Function) -> Result<(), Error> {
///     let mut number = vm.state::<RefCell<u8>>()?.borrow_mut();
///     vm.call(f, ())?;
///     *number = 1;
///     Ok(())
/// }
/// ```
/// A plain method calls Wren:
/// ```compile_fail,E0596
/// # use wren_vm::prelude::*;
/// #[derive(WrenForeign, Default)]
/// struct A;
/// #[wren_methods]
/// impl A {
///     #[wren]
///     fn f(&self, vm: &Vm, f: Function) {
///         let _ = vm.call(&f, ());
///     }
/// }
/// ```
/// A method that can call Wren borrows an argument:
/// ```compile_fail,E0502
/// # use wren_vm::prelude::*;
/// #[derive(WrenForeign, Default)]
/// struct A;
/// #[wren_methods]
/// impl A {
///     #[wren]
///     fn f(&self, vm: &mut Vm, list: List<'_>) {}
/// }
/// ```
/// A method keeps its argument:
/// ```compile_fail,E0521
/// # use wren_vm::prelude::*;
/// # use std::cell::RefCell;
/// thread_local!(static KEPT: RefCell<Option<List<'static>>> = RefCell::new(None));
/// #[derive(WrenForeign, Default)]
/// struct A;
/// #[wren_methods]
/// impl A {
///     #[wren]
///     fn f(&self, list: List<'_>) {
///         KEPT.set(Some(list));
///     }
/// }
/// ```
/// A closure keeps the result of its call:
/// ```compile_fail,E0521
/// # use wren_vm::{prelude::*, Returned};
/// # use std::cell::RefCell;
/// thread_local!(static KEPT: RefCell<Option<Returned<'static>>> = RefCell::new(None));
/// Bindings::new().class("main", "A").method("f()", |call| {
///     KEPT.set(Some(call.returns(1.0)?));
///     Err("".into())
/// });
/// ```
/// Handles and VMs go to another thread:
/// ```compile_fail,E0277
/// # use wren_vm::prelude::*;
/// fn f(handle: Handle) {
///     std::thread::spawn(move || drop(handle));
/// }
/// ```
/// ```compile_fail,E0277
/// # use wren_vm::prelude::*;
/// fn f(vm: Vm) {
///     std::thread::spawn(move || drop(vm));
/// }
/// ```
/// ```compile_fail,E0277
/// # use wren_vm::prelude::*;
/// static VM: std::sync::OnceLock<Vm> = std::sync::OnceLock::new();
/// ```
struct Misuse;
