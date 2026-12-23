//! Methods of `Fiber`.

use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    vm.static_primitive(vm.core.fiber, "abort(_)", abort);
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
