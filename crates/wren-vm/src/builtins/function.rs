//! Methods of `Fn`.

use alloc::format;

use crate::builtins::receiver;
use crate::heap::{Closure, Method};
use crate::value::Value;
use crate::vm::{Raised, Vm};

/// The most parameters a method can have.
const MAX_PARAMETERS: usize = 16;

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.function;
    vm.static_primitive(class, "new(_)", new);
    vm.primitive(class, "arity", arity);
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

fn arity(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let function = vm.heap.closure(receiver(this)).function;
    let arity = vm.functions[function.0 as usize].arity;
    Ok(Value::number(arity.into()))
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

    #[test]
    fn arity_is_the_number_of_parameters() {
        let mut vm = Vm::new(Config::default());
        let source = "var a = Fn.new { 1 }.arity\nvar b = Fn.new {|x, y| 1 }.arity";
        vm.interpret("main", source).unwrap();
        let module = vm.module(Some("main"));
        let arity = |name| vm.program.variable(module, name);
        assert_eq!(arity("a"), Some(Value::number(0.0)));
        assert_eq!(arity("b"), Some(Value::number(2.0)));
    }
}
