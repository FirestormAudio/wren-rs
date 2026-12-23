//! Methods of `Object`, `Class`, `Bool` and `Null`.

use crate::heap::Class;
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(crate) fn install_object(vm: &mut Vm) {
    let class = vm.core.object;
    vm.primitive(class, "!", |_, _, _, _| Ok(Value::FALSE));
    vm.primitive(class, "==(_)", equal);
    vm.primitive(class, "!=(_)", not_equal);
    vm.primitive(class, "is(_)", is);
    vm.primitive(class, "toString", to_string);
    vm.primitive(class, "type", |vm, this, _, _| Ok(vm.class_of(this).into()));
}

pub(crate) fn install_class(vm: &mut Vm) {
    let class = vm.core.class;
    vm.primitive(class, "name", class_name);
    vm.primitive(class, "supertype", class_supertype);
    vm.primitive(class, "toString", class_name);
    vm.primitive(class, "attributes", class_attributes);
}

pub(crate) fn install_object_metaclass(vm: &mut Vm) {
    vm.static_primitive(vm.core.object, "same(_,_)", |vm, _, a, b| {
        Ok(Value::bool(vm.same(a, b)))
    });
}

pub(crate) fn install_bool_and_null(vm: &mut Vm) {
    let class = vm.core.bool;
    vm.primitive(class, "!", |_, this, _, _| {
        Ok(Value::bool(this == Value::FALSE))
    });
    vm.primitive(class, "toString", |vm, this, _, _| {
        let text: &[u8] = if this == Value::TRUE {
            b"true"
        } else {
            b"false"
        };
        vm.heap.try_string(text)
    });
    let class = vm.core.null;
    vm.primitive(class, "!", |_, _, _, _| Ok(Value::TRUE));
    vm.primitive(class, "toString", |vm, _, _, _| vm.heap.try_string(b"null"));
}

fn equal(vm: &mut Vm, this: Value, other: Value, _: Value) -> Result<Value, Raised> {
    Ok(Value::bool(vm.same(this, other)))
}

fn not_equal(vm: &mut Vm, this: Value, other: Value, _: Value) -> Result<Value, Raised> {
    Ok(Value::bool(!vm.same(this, other)))
}

fn is(vm: &mut Vm, this: Value, class: Value, _: Value) -> Result<Value, Raised> {
    let Some(wanted) = class.as_object::<Class>() else {
        return vm.raise("Right operand must be a class.");
    };
    let mut class = Some(vm.class_of(this));
    while let Some(id) = class {
        if id == wanted {
            return Ok(Value::TRUE);
        }
        class = vm.heap.class(id).superclass;
    }
    Ok(Value::FALSE)
}

fn to_string(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let name = vm.heap.class(vm.class_of(this)).name;
    let name = vm.bytes(name).unwrap_or_default();
    let text = [b"instance of ", name].concat();
    vm.heap.try_string(&text)
}

/// The class that a method of `Class` was called on. A class can inherit from a
/// metaclass, and then its instances have these methods without being classes.
fn class(vm: &mut Vm, this: Value) -> Result<&Class, Raised> {
    match this.as_object() {
        Some(id) => Ok(vm.heap.class(id)),
        None => vm.raise("Receiver must be a class."),
    }
}

fn class_name(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(class(vm, this)?.name)
}

fn class_supertype(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let superclass = class(vm, this)?.superclass;
    Ok(superclass.map_or(Value::NULL, Value::from))
}

fn class_attributes(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(class(vm, this)?.attributes)
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    fn text(vm: &mut Vm, receiver: Value, signature: &str) -> String {
        let value = call(vm, receiver, signature, &[]).unwrap();
        String::from_utf8(vm.bytes(value).unwrap().into()).unwrap()
    }

    #[test]
    fn objects_have_default_operators() {
        let mut vm = Vm::bare(Config::default());
        let name = vm.string("Point");
        let class = vm.new_class(name, vm.core.object, 0).unwrap();
        let [a, b] = [(); 2].map(|()| Value::from(vm.heap.new_instance(class, 0)));
        for (signature, args, result) in [
            ("!", &[][..], Value::FALSE),
            ("==(_)", &[a], Value::TRUE),
            ("==(_)", &[b], Value::FALSE),
            ("!=(_)", &[a], Value::FALSE),
            ("!=(_)", &[b], Value::TRUE),
            ("type", &[], class.into()),
        ] {
            assert_eq!(call(&mut vm, a, signature, args), Ok(result));
        }
        assert_eq!(text(&mut vm, a, "toString"), "instance of Point");
    }

    #[test]
    fn is_looks_at_all_superclasses() {
        let mut vm = Vm::bare(Config::default());
        let names = ["Base", "Derived"].map(|name| vm.string(name));
        let base = vm.new_class(names[0], vm.core.object, 0).unwrap();
        let derived = vm.new_class(names[1], base, 0).unwrap();
        let object = Value::from(vm.heap.new_instance(derived, 0));
        for (value, class, result) in [
            (object, derived, true),
            (object, base, true),
            (object, vm.core.object, true),
            (object, vm.core.num, false),
            (derived.into(), vm.core.class, true),
            (derived.into(), vm.core.object, true),
            (derived.into(), base, false),
            (Value::NULL, vm.core.null, true),
        ] {
            assert_eq!(
                call(&mut vm, value, "is(_)", &[class.into()]),
                Ok(Value::bool(result))
            );
        }
        assert_eq!(
            call(&mut vm, object, "is(_)", &[object]),
            Err("Right operand must be a class.".into())
        );
    }

    #[test]
    fn same_compares_numbers_by_their_bits() {
        let mut vm = Vm::bare(Config::default());
        let object = vm.core.object.into();
        let [zero, negative, nan] = [0.0, -0.0, f64::NAN].map(Value::number);
        for (a, b, result) in [(zero, negative, false), (nan, nan, true)] {
            assert_eq!(
                call(&mut vm, object, "same(_,_)", &[a, b]),
                Ok(Value::bool(result))
            );
        }
    }

    #[test]
    fn classes_describe_themselves() {
        let mut vm = Vm::bare(Config::default());
        let core = vm.core;
        let num = Value::from(core.num);
        assert_eq!(text(&mut vm, num, "name"), "Num");
        assert_eq!(text(&mut vm, num, "toString"), "Num");
        assert_eq!(call(&mut vm, num, "attributes", &[]), Ok(Value::NULL));
        let metaclass = call(&mut vm, num, "type", &[]).unwrap();
        assert_eq!(text(&mut vm, metaclass, "name"), "Num metaclass");
        for (class, superclass) in [
            (num, core.object.into()),
            (core.class.into(), core.object.into()),
            (metaclass, core.class.into()),
            (core.object.into(), Value::NULL),
        ] {
            assert_eq!(call(&mut vm, class, "supertype", &[]), Ok(superclass));
        }
    }

    #[test]
    fn booleans_and_null() {
        let mut vm = Vm::bare(Config::default());
        for (value, not, name) in [
            (Value::TRUE, Value::FALSE, "true"),
            (Value::FALSE, Value::TRUE, "false"),
            (Value::NULL, Value::TRUE, "null"),
        ] {
            assert_eq!(call(&mut vm, value, "!", &[]), Ok(not));
            assert_eq!(text(&mut vm, value, "toString"), name);
        }
    }
}
