//! Methods of the built-in classes that are not written in Wren.

pub(crate) mod function;
pub(crate) mod list;
pub(crate) mod num;
pub(crate) mod object;
pub(crate) mod range;
pub(crate) mod string;
pub(crate) mod system;

use crate::vm::Vm;
#[cfg(test)]
use crate::{heap::Method, value::Value, vm::Raised};
#[cfg(test)]
use alloc::string::String;

/// Add the methods to the classes in [`Vm::core`], except `Object` and `Class`.
pub(crate) fn install(vm: &mut Vm) {
    object::install_bool_and_null(vm);
    function::install(vm);
    list::install(vm);
    num::install(vm);
    range::install(vm);
    string::install(vm);
    system::install(vm);
}

/// Call a built-in method. Returns the message if it raises an error.
#[cfg(test)]
pub(crate) fn call(
    vm: &mut Vm,
    receiver: Value,
    signature: &str,
    args: &[Value],
) -> Result<Value, String> {
    let class = vm.class_of(receiver);
    let symbol = usize::from(vm.symbols.intern(signature));
    let Some(&Method::Primitive(method)) = vm.heap.class(class).methods.get(symbol) else {
        panic!("no primitive {signature}");
    };
    let arg = |index| args.get(index).copied().unwrap_or(Value::NULL);
    method(vm, receiver, arg(0), arg(1)).map_err(|Raised| vm.error_text())
}
