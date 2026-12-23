//! Methods of the built-in classes that are not written in Wren.

pub(crate) mod function;
pub(crate) mod list;
pub(crate) mod num;
pub(crate) mod object;
pub(crate) mod range;
pub(crate) mod string;
pub(crate) mod system;

use crate::vm::Vm;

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
