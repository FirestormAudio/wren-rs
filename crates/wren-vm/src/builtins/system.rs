//! Methods of `System`.

use crate::builtins::string::expect_string;
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.system;
    vm.static_primitive(class, "clock", clock);
    vm.static_primitive(class, "gc()", gc);
    vm.static_primitive(class, "writeString_(_)", write_string);
}

fn clock(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let time = (vm.config.clock)();
    // The bits of an unknown NaN could stand for another value.
    Ok(Value::number(if time.is_nan() { f64::NAN } else { time }))
}

fn gc(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    vm.heap.collect_soon();
    Ok(Value::NULL)
}

/// Writes up to the first NUL.
fn write_string(vm: &mut Vm, _: Value, text: Value, _: Value) -> Result<Value, Raised> {
    let string = expect_string(vm, text, "Argument")?;
    let bytes = &vm.heap.str(string).bytes;
    vm.spend_work(bytes.len());
    let end = bytes.iter().position(|&byte| byte == 0);
    (vm.config.write)(&bytes[..end.unwrap_or(bytes.len())]);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;
    use alloc::rc::Rc;
    use alloc::vec::Vec;
    use core::cell::RefCell;

    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    #[test]
    fn strings_are_written_up_to_a_nul() {
        let output = Rc::new(RefCell::new(Vec::new()));
        let written = output.clone();
        let mut vm = Vm::bare(Config {
            write: Box::new(move |bytes| written.borrow_mut().push(bytes.to_vec())),
            ..Config::default()
        });
        let system = vm.core.system.into();
        for text in [&b"a\xff"[..], b"", b"ab\0cd"] {
            let text = vm.heap.string(text);
            assert_eq!(call(&mut vm, system, "writeString_(_)", &[text]), Ok(text));
        }
        assert_eq!(*output.borrow(), [&b"a\xff"[..], b"", b"ab"]);
        assert_eq!(
            call(&mut vm, system, "writeString_(_)", &[Value::NULL]),
            Err("Argument must be a string.".into())
        );
    }

    #[test]
    fn the_clock_comes_from_the_config() {
        for (clock, time) in [
            ((|| 1.5) as fn() -> f64, Value::number(1.5)),
            (|| f64::from_bits(u64::MAX), Value::number(f64::NAN)),
        ] {
            let mut vm = Vm::bare(Config {
                clock,
                ..Config::default()
            });
            let system = vm.core.system.into();
            assert_eq!(call(&mut vm, system, "clock", &[]), Ok(time));
        }
    }

    #[test]
    fn gc_requests_a_collection() {
        let mut vm = Vm::bare(Config::default());
        let system = vm.core.system.into();
        assert!(!vm.heap.should_collect());
        assert_eq!(call(&mut vm, system, "gc()", &[]), Ok(Value::NULL));
        assert!(vm.heap.should_collect());
    }
}
