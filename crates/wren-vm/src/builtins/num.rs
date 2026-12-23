//! Methods of `Num`.

use core::f64::consts::{PI, TAU};

use crate::heap::Range;
use crate::number_format::{number_to_string, parse_number, OutOfRange};
use crate::value::Value;
use crate::vm::{Raised, Vm};

/// Give the class a method that takes no arguments.
macro_rules! getter {
    ($vm:ident, $signature:literal, $result:path, |$number:ident| $body:expr) => {
        $vm.primitive($vm.core.num, $signature, |_, receiver, _, _| {
            let $number = this(receiver);
            Ok($result($body))
        });
    };
}

/// Give the class a method that takes a number, which errors call `$what`.
macro_rules! binary {
    ($vm:ident, $signature:literal, $what:literal, $result:path, |$a:ident, $b:ident| $body:expr) => {
        $vm.primitive($vm.core.num, $signature, |vm, receiver, argument, _| {
            let ($a, $b) = (this(receiver), vm.expect_number(argument, $what)?);
            Ok($result($body))
        });
    };
}

macro_rules! operator {
    ($vm:ident, $signature:literal, $result:path, |$a:ident, $b:ident| $body:expr) => {
        binary!($vm, $signature, "Right operand", $result, |$a, $b| $body);
    };
}

pub(crate) fn install(vm: &mut Vm) {
    install_static(vm);
    install_operators(vm);
    install_functions(vm);
}

fn install_static(vm: &mut Vm) {
    macro_rules! constant {
        ($name:literal, $number:expr) => {
            vm.static_primitive(vm.core.num, $name, |_, _, _, _| Ok(Value::number($number)));
        };
    }
    constant!("infinity", f64::INFINITY);
    constant!("nan", f64::NAN);
    constant!("pi", PI);
    constant!("tau", TAU);
    constant!("largest", f64::MAX);
    constant!("smallest", f64::MIN_POSITIVE);
    constant!("maxSafeInteger", 9_007_199_254_740_991.0);
    constant!("minSafeInteger", -9_007_199_254_740_991.0);
    vm.static_primitive(vm.core.num, "fromString(_)", |vm, _, text, _| {
        let Some(bytes) = vm.bytes(text) else {
            return vm.raise("Argument must be a string.");
        };
        vm.spend_work(bytes.len() * 8);
        match parse_number(bytes) {
            Ok(Some(number)) => Ok(Value::number(number)),
            Ok(None) => Ok(Value::NULL),
            Err(OutOfRange) => vm.raise("Number literal is too large."),
        }
    });
}

fn install_operators(vm: &mut Vm) {
    operator!(vm, "+(_)", Value::number, |a, b| a + b);
    operator!(vm, "-(_)", Value::number, |a, b| a - b);
    operator!(vm, "*(_)", Value::number, |a, b| a * b);
    operator!(vm, "/(_)", Value::number, |a, b| a / b);
    operator!(vm, "%(_)", Value::number, |a, b| a % b);
    operator!(vm, "<(_)", Value::bool, |a, b| a < b);
    operator!(vm, ">(_)", Value::bool, |a, b| a > b);
    operator!(vm, "<=(_)", Value::bool, |a, b| a <= b);
    operator!(vm, ">=(_)", Value::bool, |a, b| a >= b);
    vm.primitive(vm.core.num, "==(_)", |_, receiver, other, _| {
        Ok(Value::bool(other.as_number() == Some(this(receiver))))
    });
    vm.primitive(vm.core.num, "!=(_)", |_, receiver, other, _| {
        Ok(Value::bool(other.as_number() != Some(this(receiver))))
    });

    operator!(vm, "&(_)", bits, |a, b| to_bits(a) & to_bits(b));
    operator!(vm, "|(_)", bits, |a, b| to_bits(a) | to_bits(b));
    operator!(vm, "^(_)", bits, |a, b| to_bits(a) ^ to_bits(b));
    // C doesn't define shifts by 32 or more. This is what processors do.
    operator!(vm, "<<(_)", bits, |a, b| u32::wrapping_shl(
        to_bits(a),
        to_bits(b)
    ));
    operator!(vm, ">>(_)", bits, |a, b| u32::wrapping_shr(
        to_bits(a),
        to_bits(b)
    ));
    getter!(vm, "~", bits, |number| !to_bits(number));
    getter!(vm, "-", Value::number, |number| -number);

    vm.primitive(vm.core.num, "..(_)", |vm, from, to, _| {
        range(vm, from, to, true)
    });
    vm.primitive(vm.core.num, "...(_)", |vm, from, to, _| {
        range(vm, from, to, false)
    });
}

fn install_functions(vm: &mut Vm) {
    getter!(vm, "abs", Value::number, |number| number.abs());
    getter!(vm, "acos", Value::number, |number| libm::acos(number));
    getter!(vm, "asin", Value::number, |number| libm::asin(number));
    getter!(vm, "atan", Value::number, |number| libm::atan(number));
    getter!(vm, "cbrt", Value::number, |number| libm::cbrt(number));
    getter!(vm, "ceil", Value::number, |number| libm::ceil(number));
    getter!(vm, "cos", Value::number, |number| libm::cos(number));
    getter!(vm, "exp", Value::number, |number| libm::exp(number));
    getter!(vm, "floor", Value::number, |number| libm::floor(number));
    getter!(vm, "log", Value::number, |number| libm::log(number));
    getter!(vm, "log2", Value::number, |number| libm::log2(number));
    getter!(vm, "round", Value::number, |number| libm::round(number));
    getter!(vm, "sin", Value::number, |number| libm::sin(number));
    getter!(vm, "sqrt", Value::number, |number| libm::sqrt(number));
    getter!(vm, "tan", Value::number, |number| libm::tan(number));
    getter!(vm, "truncate", Value::number, |number| libm::trunc(number));
    getter!(vm, "fraction", Value::number, |number| {
        if number.is_infinite() {
            0_f64.copysign(number)
        } else {
            (number - libm::trunc(number)).copysign(number)
        }
    });
    getter!(vm, "sign", Value::number, |number| {
        f64::from(i8::from(number > 0.0) - i8::from(number < 0.0))
    });
    getter!(vm, "isInfinity", Value::bool, |number| number.is_infinite());
    getter!(vm, "isInteger", Value::bool, |number| {
        number.is_finite() && libm::trunc(number) == number
    });
    getter!(vm, "isNan", Value::bool, |number| number.is_nan());
    vm.primitive(vm.core.num, "toString", |vm, receiver, _, _| {
        vm.heap
            .try_string(number_to_string(this(receiver)).as_bytes())
    });

    binary!(vm, "atan(_)", "x value", Value::number, |y, x| {
        libm::atan2(y, x)
    });
    binary!(vm, "pow(_)", "Power value", Value::number, |base, power| {
        libm::pow(base, power)
    });
    // Unlike `f64::min` and `f64::max`, these return the argument if one of the
    // numbers is NaN.
    binary!(vm, "min(_)", "Other value", Value::number, |a, b| {
        if a <= b {
            a
        } else {
            b
        }
    });
    binary!(vm, "max(_)", "Other value", Value::number, |a, b| {
        if a > b {
            a
        } else {
            b
        }
    });
    vm.primitive(vm.core.num, "clamp(_,_)", |vm, receiver, min, max| {
        let number = this(receiver);
        let min = vm.expect_number(min, "Min value")?;
        let max = vm.expect_number(max, "Max value")?;
        Ok(Value::number(if number < min {
            min
        } else if number > max {
            max
        } else {
            number
        }))
    });
}

/// The receiver as a number, which it always is.
#[inline(always)]
fn this(receiver: Value) -> f64 {
    debug_assert!(receiver.is_number());
    f64::from_bits(receiver.to_bits())
}

/// The number as the bitwise operators see it: a whole number modulo 2^32. C only
/// defines this for numbers from 0 to 2^32. For others, this is what upstream does
/// on x86-64.
#[inline(always)]
fn to_bits(number: f64) -> u32 {
    let bits = number as u32;
    if f64::from(bits) == number {
        bits
    } else {
        wrap(number)
    }
}

#[cold]
fn wrap(number: f64) -> u32 {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&number) {
        number as i64 as u32
    } else {
        0
    }
}

#[inline(always)]
fn bits(bits: u32) -> Value {
    Value::number(f64::from(bits))
}

#[inline(always)]
fn range(vm: &mut Vm, from: Value, to: Value, inclusive: bool) -> Result<Value, Raised> {
    let to = vm.expect_number(to, "Right hand side of range")?;
    let range = vm.heap.try_new_range(Range {
        from: this(from),
        to,
        inclusive,
    });
    Ok(range?.into())
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use core::f64::consts::PI;

    use super::*;
    use crate::builtins::call;
    use crate::value::Value;
    use crate::vm::Config;

    const INF: f64 = f64::INFINITY;
    const NAN: f64 = f64::NAN;

    fn call_with(receiver: f64, signature: &str, args: &[f64]) -> Value {
        let mut vm = Vm::bare(Config::default());
        let args: alloc::vec::Vec<_> = args.iter().copied().map(Value::number).collect();
        call(&mut vm, Value::number(receiver), signature, &args).unwrap()
    }

    /// Check the result of a method. All NaNs are the same, zeros are not.
    #[track_caller]
    fn check(receiver: f64, signature: &str, args: &[f64], expected: f64) {
        let result = call_with(receiver, signature, args).as_number().unwrap();
        assert!(
            result.to_bits() == expected.to_bits() || result.is_nan() && expected.is_nan(),
            "{receiver} {signature} {args:?} is {result}, not {expected}"
        );
    }

    #[track_caller]
    fn check_bool(receiver: f64, signature: &str, args: &[f64], expected: bool) {
        let result = call_with(receiver, signature, args);
        assert_eq!(
            result,
            Value::bool(expected),
            "{receiver} {signature} {args:?}"
        );
    }

    #[test]
    fn constants() {
        let mut vm = Vm::bare(Config::default());
        let class = vm.core.num.into();
        for (name, number) in [
            ("infinity", INF),
            ("nan", NAN),
            ("pi", PI),
            ("tau", 2.0 * PI),
            ("largest", f64::MAX),
            ("smallest", f64::MIN_POSITIVE),
            ("maxSafeInteger", 9_007_199_254_740_991.0),
            ("minSafeInteger", -9_007_199_254_740_991.0),
        ] {
            assert_eq!(call(&mut vm, class, name, &[]), Ok(Value::number(number)));
        }
    }

    #[test]
    fn arithmetic() {
        check(5.0, "+(_)", &[3.0], 8.0);
        check(5.0, "-(_)", &[3.0], 2.0);
        check(5.0, "*(_)", &[3.0], 15.0);
        check(5.0, "/(_)", &[2.0], 2.5);
        check(1.0, "/(_)", &[-0.0], -INF);
        check(0.0, "/(_)", &[0.0], NAN);
        check(0.0, "-", &[], -0.0);
    }

    #[test]
    fn the_remainder_has_the_sign_of_the_left_side() {
        check(-4.0, "%(_)", &[3.0], -1.0);
        check(4.0, "%(_)", &[-3.0], 1.0);
        check(5.5, "%(_)", &[2.0], 1.5);
        check(-5.0, "%(_)", &[5.0], -0.0);
        check(5.0, "%(_)", &[INF], 5.0);
        check(5.0, "%(_)", &[0.0], NAN);
        check(1e300, "%(_)", &[7.0], 1.0);
    }

    #[test]
    fn comparison() {
        for (a, b, less, equal) in [
            (1.0, 2.0, true, false),
            (2.0, 1.0, false, false),
            (0.0, -0.0, false, true),
        ] {
            check_bool(a, "<(_)", &[b], less);
            check_bool(a, "<=(_)", &[b], less || equal);
            check_bool(a, ">(_)", &[b], !less && !equal);
            check_bool(a, ">=(_)", &[b], !less);
            check_bool(a, "==(_)", &[b], equal);
            check_bool(a, "!=(_)", &[b], !equal);
        }
        for signature in ["<(_)", "<=(_)", ">(_)", ">=(_)", "==(_)"] {
            check_bool(NAN, signature, &[NAN], false);
        }
        check_bool(NAN, "!=(_)", &[NAN], true);
    }

    #[test]
    fn numbers_only_equal_numbers() {
        let mut vm = Vm::bare(Config::default());
        let (one, text) = (Value::number(1.0), vm.string("1"));
        for other in [text, Value::NULL, Value::TRUE] {
            assert_eq!(call(&mut vm, one, "==(_)", &[other]), Ok(Value::FALSE));
            assert_eq!(call(&mut vm, one, "!=(_)", &[other]), Ok(Value::TRUE));
        }
    }

    #[test]
    fn bitwise_operators_use_32_bits() {
        let (a, b) = (f64::from(0xf0f0_f0f0_u32), f64::from(0x3c3c_3c3c_u32));
        check(a, "&(_)", &[b], f64::from(0x3030_3030_u32));
        check(a, "|(_)", &[b], f64::from(0xfcfc_fcfc_u32));
        check(a, "^(_)", &[b], f64::from(0xcccc_cccc_u32));
        check(a, "<<(_)", &[1.0], f64::from(0xe1e1_e1e0_u32));
        check(a, ">>(_)", &[1.0], f64::from(0x7878_7878_u32));
        check(0.0, "~", &[], f64::from(u32::MAX));
        check(345.67, "~", &[], 4_294_966_950.0);
    }

    #[test]
    fn bitwise_operands_are_truncated_and_wrap_around() {
        for (number, bits) in [
            (3.7, 3.0),
            (-0.5, 0.0),
            (-1.0, 4_294_967_295.0),
            (1e15, 2_764_472_320.0),
            (1e300, 0.0),
            (-1e300, 0.0),
            (-INF, 0.0),
            (NAN, 0.0),
            (4_294_967_295.9, 4_294_967_295.0),
            (4_294_967_296.0, 0.0),
            (INF, 0.0),
        ] {
            check(number, "|(_)", &[0.0], bits);
            check(0.0, "|(_)", &[number], bits);
        }
    }

    #[test]
    fn only_the_low_5_bits_of_a_shift_count() {
        for (shift, left, right) in [
            (31.0, 2_147_483_648.0, 0.0),
            (32.0, 5.0, 5.0),
            (33.0, 10.0, 2.0),
            (INF, 5.0, 5.0),
        ] {
            check(5.0, "<<(_)", &[shift], left);
            check(5.0, ">>(_)", &[shift], right);
        }
    }

    #[test]
    fn rounding() {
        for (number, floor, ceil, round, truncate) in [
            (2.5, 2.0, 3.0, 3.0, 2.0),
            (-2.5, -3.0, -2.0, -3.0, -2.0),
            (-0.3, -1.0, -0.0, -0.0, -0.0),
            (0.499_999_999_999_999_94, 0.0, 1.0, 0.0, 0.0),
            (-0.0, -0.0, -0.0, -0.0, -0.0),
            (-INF, -INF, -INF, -INF, -INF),
            (NAN, NAN, NAN, NAN, NAN),
        ] {
            check(number, "floor", &[], floor);
            check(number, "ceil", &[], ceil);
            check(number, "round", &[], round);
            check(number, "truncate", &[], truncate);
        }
    }

    #[test]
    fn the_fraction_keeps_the_sign() {
        check(1.25, "fraction", &[], 0.25);
        check(-1.25, "fraction", &[], -0.25);
        check(-123.0, "fraction", &[], -0.0);
        check(INF, "fraction", &[], 0.0);
        check(-INF, "fraction", &[], -0.0);
        check(NAN, "fraction", &[], NAN);
    }

    #[test]
    fn functions() {
        for (number, signature, expected) in [
            (-1.5, "abs", 1.5),
            (1.0, "acos", 0.0),
            (2.0, "acos", NAN),
            (1.0, "asin", PI / 2.0),
            (1.0, "atan", PI / 4.0),
            (-8.0, "cbrt", -2.0),
            (0.0, "cos", 1.0),
            (0.0, "sin", 0.0),
            (0.0, "tan", 0.0),
            (9.0, "sqrt", 3.0),
            (-1.0, "sqrt", NAN),
            (1.0, "log", 0.0),
            (0.0, "log", -INF),
            (1024.0, "log2", 10.0),
            (0.0, "exp", 1.0),
        ] {
            check(number, signature, &[], expected);
        }
        check(-0.0, "atan(_)", &[-1.0], -PI);
        check(1.0, "atan(_)", &[1.0], PI / 4.0);
        check(2.0, "pow(_)", &[10.0], 1024.0);
        check(1.0, "pow(_)", &[NAN], 1.0);
        check(NAN, "pow(_)", &[0.0], 1.0);
    }

    #[test]
    fn min_max_and_clamp_compare_like_upstream() {
        check(4.0, "min(_)", &[6.0], 4.0);
        check(4.0, "max(_)", &[6.0], 6.0);
        // The receiver wins only one of these.
        check(0.0, "min(_)", &[-0.0], 0.0);
        check(0.0, "max(_)", &[-0.0], -0.0);
        for signature in ["min(_)", "max(_)"] {
            check(NAN, signature, &[1.0], 1.0);
            check(1.0, signature, &[NAN], NAN);
        }
        check(5.0, "clamp(_,_)", &[1.0, 3.0], 3.0);
        check(0.0, "clamp(_,_)", &[1.0, 3.0], 1.0);
        check(5.0, "clamp(_,_)", &[7.0, 1.0], 7.0);
        check(NAN, "clamp(_,_)", &[1.0, 3.0], NAN);
        check(2.0, "clamp(_,_)", &[NAN, NAN], 2.0);
    }

    #[test]
    fn classification() {
        for (number, infinity, integer, nan, sign) in [
            (3.0, false, true, false, 1.0),
            (-3.5, false, false, false, -1.0),
            (-0.0, false, true, false, 0.0),
            (1e300, false, true, false, 1.0),
            (-INF, true, false, false, -1.0),
            (NAN, false, false, true, 0.0),
        ] {
            check_bool(number, "isInfinity", &[], infinity);
            check_bool(number, "isInteger", &[], integer);
            check_bool(number, "isNan", &[], nan);
            check(number, "sign", &[], sign);
        }
    }

    #[test]
    fn ranges() {
        let mut vm = Vm::bare(Config::default());
        for (signature, inclusive) in [("..(_)", true), ("...(_)", false)] {
            let to = Value::number(-2.5);
            let range = call(&mut vm, Value::number(1.0), signature, &[to]).unwrap();
            let range = vm.heap.range(range.as_object().unwrap());
            assert_eq!(
                (range.from, range.to, range.inclusive),
                (1.0, -2.5, inclusive)
            );
        }
    }

    #[test]
    fn to_string() {
        let text = |number| {
            let mut vm = Vm::bare(Config::default());
            let text = call(&mut vm, Value::number(number), "toString", &[]).unwrap();
            String::from_utf8(vm.bytes(text).unwrap().to_vec()).unwrap()
        };
        assert_eq!(text(-0.1), "-0.1");
        assert_eq!(text(NAN), "nan");
    }

    #[test]
    fn from_string() {
        let mut vm = Vm::bare(Config::default());
        let class = vm.core.num.into();
        let mut parse = |text: &str| {
            let text = vm.string(text);
            call(&mut vm, class, "fromString(_)", &[text])
        };
        assert_eq!(parse(" 12.5 "), Ok(Value::number(12.5)));
        assert_eq!(parse("-nan(0x4000000000001)"), Ok(Value::number(NAN)));
        assert_eq!(parse("12 apples"), Ok(Value::NULL));
        let error = Err("Number literal is too large.".into());
        assert_eq!(parse("1e999"), error);
        let error = Err("Argument must be a string.".into());
        assert_eq!(call(&mut vm, class, "fromString(_)", &[Value::TRUE]), error);
    }

    #[test]
    fn arguments_must_be_numbers() {
        let mut vm = Vm::bare(Config::default());
        let (one, text) = (Value::number(1.0), vm.string("1"));
        let mut check = |signature, args: &[Value], what| {
            let error = alloc::format!("{what} must be a number.");
            assert_eq!(call(&mut vm, one, signature, args), Err(error));
        };
        for signature in [
            "+(_)", "-(_)", "*(_)", "/(_)", "%(_)", "<(_)", ">(_)", "<=(_)", ">=(_)", "&(_)",
            "|(_)", "^(_)", "<<(_)", ">>(_)",
        ] {
            check(signature, &[text], "Right operand");
            check(signature, &[Value::NULL], "Right operand");
        }
        check("..(_)", &[text], "Right hand side of range");
        check("...(_)", &[text], "Right hand side of range");
        check("min(_)", &[text], "Other value");
        check("max(_)", &[text], "Other value");
        check("atan(_)", &[text], "x value");
        check("pow(_)", &[text], "Power value");
        check("clamp(_,_)", &[text, text], "Min value");
        check("clamp(_,_)", &[one, text], "Max value");
    }
}
