//! Methods of `Fiber`. The interpreter runs those that switch to another fiber,
//! see [`Vm::switch`].

use crate::builtins::receiver;
use crate::fibers::{Fiber, Switch};
use crate::heap::{Closure, Method};
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.fiber;
    vm.static_primitive(class, "new(_)", new);
    vm.static_primitive(class, "abort(_)", abort);
    vm.static_primitive(class, "current", current);
    vm.primitive(class, "error", error);
    vm.primitive(class, "isDone", is_done);
    let metaclass = vm.class_of(class.into());
    for (class, signature, action) in [
        (metaclass, "suspend()", Switch::Suspend),
        (metaclass, "yield()", Switch::Yield),
        (metaclass, "yield(_)", Switch::Yield),
        (class, "call()", Switch::Call),
        (class, "call(_)", Switch::Call),
        (class, "transfer()", Switch::Transfer),
        (class, "transfer(_)", Switch::Transfer),
        (class, "transferError(_)", Switch::TransferError),
        (class, "try()", Switch::Try),
        (class, "try(_)", Switch::Try),
    ] {
        let symbol = vm.symbols.intern(signature);
        vm.set_method(class, symbol, Method::Switch(action));
    }
}

fn new(vm: &mut Vm, _: Value, function: Value, _: Value) -> Result<Value, Raised> {
    let Some(closure) = function.as_object::<Closure>() else {
        return vm.raise("Argument must be a function.");
    };
    let function = vm.heap.closure(closure).function;
    if vm.functions[function.0 as usize].arity > 1 {
        return vm.raise("Function cannot take more than one parameter.");
    }
    Ok(vm.heap.new_fiber(Fiber::new(closure)).into())
}

fn abort(vm: &mut Vm, this: Value, error: Value, _: Value) -> Result<Value, Raised> {
    vm.error = error;
    // `null` means that there is no error.
    if error == Value::NULL {
        Ok(this)
    } else {
        Err(Raised)
    }
}

fn current(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(vm.fiber.into())
}

fn error(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(vm.heap.fiber(receiver(this)).error)
}

fn is_done(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(Value::bool(vm.heap.fiber(receiver(this)).is_done()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    #[test]
    fn abort_raises_any_value_but_null() {
        let mut vm = Vm::bare(Config::default());
        let fiber = vm.core.fiber.into();
        let text = vm.string("text");
        for error in [text, Value::FALSE, Value::number(0.0)] {
            assert!(call(&mut vm, fiber, "abort(_)", &[error]).is_err());
            assert_eq!(vm.error, error);
        }
        assert_eq!(call(&mut vm, fiber, "abort(_)", &[Value::NULL]), Ok(fiber));
        assert_eq!(vm.error, Value::NULL);
    }
}
