//! Methods of the built-in classes that are not written in Wren.

pub(crate) mod fiber;
pub(crate) mod function;
pub(crate) mod list;
pub(crate) mod map;
pub(crate) mod num;
pub(crate) mod object;
pub(crate) mod range;
pub(crate) mod slice;
pub(crate) mod string;
pub(crate) mod system;

use alloc::vec::Vec;

use crate::value::{Id, Object, Value};
use crate::vm::{Raised, Vm};

/// Add the methods to the classes in [`Vm::core`], except `Object` and `Class`.
pub(crate) fn install(vm: &mut Vm) {
    object::install_bool_and_null(vm);
    fiber::install(vm);
    function::install(vm);
    list::install(vm);
    map::install(vm);
    num::install(vm);
    range::install(vm);
    string::install(vm);
    system::install(vm);
}

/// The object a method was called on. The receiver always has the right type,
/// because the classes with these methods can't be inherited from.
#[inline(always)]
pub(crate) fn receiver<T: Object>(this: Value) -> Id<T> {
    this.as_object()
        .expect("the receiver is an instance of the method's class")
}

/// An empty vector with room for `count` items. An error if that is more memory
/// than a script may use.
#[inline]
pub(crate) fn with_capacity<T>(vm: &mut Vm, count: usize) -> Result<Vec<T>, Raised> {
    let mut items = Vec::new();
    if count.saturating_mul(size_of::<T>()) > vm.config.max_heap_size
        || items.try_reserve_exact(count).is_err()
    {
        return out_of_memory(vm);
    }
    Ok(items)
}

#[cold]
pub(crate) fn out_of_memory<T>(vm: &mut Vm) -> Result<T, Raised> {
    vm.raise("Out of memory.")
}

/// Call a primitive method of any object by its signature.
#[cfg(test)]
pub(crate) fn call(
    vm: &mut Vm,
    receiver: Value,
    signature: &str,
    args: &[Value],
) -> Result<Value, alloc::string::String> {
    use crate::heap::Method;

    let symbol = usize::from(vm.symbols.intern(signature));
    let class = vm.class_of(receiver);
    let Some(&Method::Primitive(method)) = vm.heap.class(class).methods.get(symbol) else {
        panic!("no primitive {signature}");
    };
    let arg = |index| args.get(index).copied().unwrap_or(Value::NULL);
    method(vm, receiver, arg(0), arg(1)).map_err(|Raised| vm.error_text())
}
