//! Methods of `Fn`.

use alloc::format;

use crate::heap::{Closure, Method};
use crate::value::Value;
use crate::vm::{Raised, Vm};

/// The most parameters a method can have.
const MAX_PARAMETERS: usize = 16;

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.function;
    vm.static_primitive(class, "new(_)", new);
    vm.primitive(class, "toString", to_string);
    for count in 0..=MAX_PARAMETERS {
        let parameters = ["_"; MAX_PARAMETERS][..count].join(",");
        let symbol = vm.symbols.intern(&format!("call({parameters})"));
        vm.set_method(class, symbol, Method::CallFn);
    }
}

fn new(vm: &mut Vm, _: Value, function: Value, _: Value) -> Result<Value, Raised> {
    if function.as_object::<Closure>().is_none() {
        return vm.raise("Argument must be a function.");
    }
    Ok(function)
}

fn to_string(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(vm.string("<fn>"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    #[test]
    fn new_returns_the_function() {
        let mut vm = Vm::bare(Config::default());
        let class = vm.core.function.into();
        let function = vm.heap.new_closure(Closure::default()).into();
        assert_eq!(call(&mut vm, class, "new(_)", &[function]), Ok(function));
        assert_eq!(
            call(&mut vm, class, "new(_)", &[Value::NULL]),
            Err("Argument must be a function.".into())
        );
        let text = call(&mut vm, function, "toString", &[]).unwrap();
        assert_eq!(vm.bytes(text), Some(&b"<fn>"[..]));
    }

    #[test]
    fn functions_can_be_called_with_up_to_16_arguments() {
        let mut vm = Vm::bare(Config::default());
        let mut is_call = |signature| {
            let symbol = usize::from(vm.symbols.intern(signature));
            let methods = &vm.heap.class(vm.core.function).methods;
            matches!(methods.get(symbol), Some(Method::CallFn))
        };
        assert!(is_call("call()"));
        assert!(is_call("call(_)"));
        assert!(is_call("call(_,_)"));
        assert!(is_call("call(_,_,_,_,_,_,_,_,_,_,_,_,_,_,_,_)"));
        assert!(!is_call("call(_,_,_,_,_,_,_,_,_,_,_,_,_,_,_,_,_)"));
        assert!(!is_call("call"));
    }
}
