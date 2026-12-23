//! Methods of `Range`.

use alloc::format;

use crate::heap::Range;
use crate::number_format::number_to_string;
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    /// Give the class a method that takes no arguments.
    macro_rules! getter {
        ($signature:literal, $result:path, |$range:ident| $body:expr) => {
            vm.primitive(vm.core.range, $signature, |vm, receiver, _, _| {
                let $range = this(vm, receiver)?;
                Ok($result($body))
            });
        };
    }
    getter!("from", Value::number, |range| range.from);
    getter!("to", Value::number, |range| range.to);
    // The other end if one is NaN.
    getter!("min", Value::number, |range| {
        if range.from <= range.to || range.to.is_nan() {
            range.from
        } else {
            range.to
        }
    });
    getter!("max", Value::number, |range| {
        if range.from >= range.to || range.to.is_nan() {
            range.from
        } else {
            range.to
        }
    });
    getter!("isInclusive", Value::bool, |range| range.inclusive);
    vm.primitive(vm.core.range, "iterate(_)", iterate);
    vm.primitive(vm.core.range, "iteratorValue(_)", |_, _, iterator, _| {
        Ok(iterator)
    });
    vm.primitive(vm.core.range, "toString", |vm, receiver, _, _| {
        let range = this(vm, receiver)?;
        let dots = if range.inclusive { ".." } else { "..." };
        let (from, to) = (number_to_string(range.from), number_to_string(range.to));
        vm.heap.try_string(format!("{from}{dots}{to}").as_bytes())
    });
}

/// The receiver as a range, which it always is.
#[inline(always)]
fn this(vm: &mut Vm, receiver: Value) -> Result<&Range, Raised> {
    match receiver.as_object() {
        Some(id) => Ok(vm.heap.range(id)),
        None => vm.raise("Receiver must be a range."),
    }
}

fn iterate(vm: &mut Vm, receiver: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let &Range {
        from,
        to,
        inclusive,
    } = this(vm, receiver)?;
    if from == to && !inclusive {
        return Ok(Value::FALSE);
    }
    if iterator == Value::NULL {
        return Ok(Value::number(from));
    }
    let mut number = vm.expect_number(iterator, "Iterator")?;
    let past_end = if from < to {
        number += 1.0;
        number > to
    } else {
        number -= 1.0;
        number < to
    };
    if past_end || !inclusive && number == to {
        return Ok(Value::FALSE);
    }
    Ok(Value::number(number))
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec::Vec;

    use super::*;
    use crate::builtins::call;
    use crate::heap::Range;
    use crate::value::Value;
    use crate::vm::Config;

    const NAN: f64 = f64::NAN;

    fn range(vm: &mut Vm, from: f64, to: f64, inclusive: bool) -> Value {
        let range = vm.heap.new_range(Range {
            from,
            to,
            inclusive,
        });
        range.into()
    }

    /// The numbers a `for` loop over the range sees.
    fn numbers(from: f64, to: f64, inclusive: bool) -> Vec<f64> {
        let mut vm = Vm::bare(Config::default());
        let range = range(&mut vm, from, to, inclusive);
        let mut numbers = Vec::new();
        let mut iterator = Value::NULL;
        loop {
            iterator = call(&mut vm, range, "iterate(_)", &[iterator]).unwrap();
            if iterator == Value::FALSE {
                return numbers;
            }
            let value = call(&mut vm, range, "iteratorValue(_)", &[iterator]).unwrap();
            numbers.push(value.as_number().unwrap());
        }
    }

    #[test]
    fn iterating_goes_from_one_end_to_the_other() {
        assert_eq!(numbers(1.0, 3.0, true), [1.0, 2.0, 3.0]);
        assert_eq!(numbers(1.0, 3.0, false), [1.0, 2.0]);
        assert_eq!(numbers(3.0, 1.0, true), [3.0, 2.0, 1.0]);
        assert_eq!(numbers(3.0, 1.0, false), [3.0, 2.0]);
        assert_eq!(numbers(1.0, 1.0, true), [1.0]);
        assert_eq!(numbers(1.0, 1.0, false), []);
        assert_eq!(numbers(0.0, 2.5, false), [0.0, 1.0, 2.0]);
        assert_eq!(numbers(0.5, -1.0, true), [0.5, -0.5]);
    }

    #[test]
    fn iterating_checks_the_iterator_unless_the_range_is_empty() {
        let mut vm = Vm::bare(Config::default());
        let text = vm.string("s");
        let empty = range(&mut vm, 1.0, 1.0, false);
        assert_eq!(
            call(&mut vm, empty, "iterate(_)", &[text]),
            Ok(Value::FALSE)
        );
        let full = range(&mut vm, 1.0, 1.0, true);
        assert_eq!(
            call(&mut vm, full, "iterate(_)", &[text]),
            Err("Iterator must be a number.".into())
        );
    }

    #[test]
    fn iterating_with_nan_like_upstream() {
        let mut vm = Vm::bare(Config::default());
        let from_nan = range(&mut vm, NAN, 1.0, true);
        let to_nan = range(&mut vm, 1.0, NAN, true);
        let mut iterate = |range, iterator| {
            let iterator = Value::number(iterator);
            call(&mut vm, range, "iterate(_)", &[iterator]).unwrap()
        };
        assert_eq!(iterate(from_nan, 3.0), Value::number(2.0));
        assert_eq!(iterate(from_nan, 1.0), Value::FALSE);
        assert_eq!(iterate(to_nan, 1.0), Value::number(0.0));
        assert!(iterate(to_nan, NAN).as_number().unwrap().is_nan());
    }

    #[test]
    fn the_iterator_is_the_value() {
        let mut vm = Vm::bare(Config::default());
        let (range, text) = (range(&mut vm, 1.0, 2.0, true), vm.string("s"));
        assert_eq!(call(&mut vm, range, "iteratorValue(_)", &[text]), Ok(text));
    }

    #[test]
    fn properties() {
        let mut vm = Vm::bare(Config::default());
        for (from, to, min, max) in [
            (1.0, 3.0, 1.0, 3.0),
            (3.0, 1.0, 1.0, 3.0),
            (0.0, -0.0, 0.0, 0.0),
            (-0.0, 0.0, -0.0, -0.0),
            (NAN, 1.0, 1.0, 1.0),
            (1.0, NAN, 1.0, 1.0),
            (NAN, NAN, NAN, NAN),
        ] {
            for inclusive in [true, false] {
                let range = range(&mut vm, from, to, inclusive);
                let mut get = |name| call(&mut vm, range, name, &[]);
                assert_eq!(get("from"), Ok(Value::number(from)));
                assert_eq!(get("to"), Ok(Value::number(to)));
                assert_eq!(get("min"), Ok(Value::number(min)));
                assert_eq!(get("max"), Ok(Value::number(max)));
                assert_eq!(get("isInclusive"), Ok(Value::bool(inclusive)));
            }
        }
    }

    #[test]
    fn to_string() {
        let text = |from, to, inclusive| {
            let mut vm = Vm::bare(Config::default());
            let range = range(&mut vm, from, to, inclusive);
            let text = call(&mut vm, range, "toString", &[]).unwrap();
            String::from_utf8(vm.bytes(text).unwrap().to_vec()).unwrap()
        };
        assert_eq!(text(1.0, -2.5, true), "1..-2.5");
        assert_eq!(text(NAN, 1e20, false), "nan...1e+20");
    }
}
