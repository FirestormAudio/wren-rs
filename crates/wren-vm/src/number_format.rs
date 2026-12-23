//! Converts between numbers and text like C's `printf` and `strtod`.

use alloc::format;
use alloc::string::{String, ToString};
use core::cmp::Ordering;

/// Significant digits of a number as text.
const PRECISION: usize = 14;

/// Like `%.14g` in C, except for infinity and NaN.
pub(crate) fn number_to_string(number: f64) -> String {
    if number.is_nan() {
        return "nan".into();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "infinity"
        } else {
            "-infinity"
        }
        .into();
    }
    // Integers with up to 14 digits, which are the most common numbers.
    let integer = number as i64;
    if number.abs() < 1e14
        && integer as f64 == number
        && (integer != 0 || number.is_sign_positive())
    {
        return integer.to_string();
    }

    // This rounds to the right number of digits: `d.ddde-x`.
    let text = format!("{:.*e}", PRECISION - 1, number.abs());
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let mut digits = mantissa.replace('.', "");
    digits.truncate(digits.trim_end_matches('0').len().max(1));

    let mut text = String::from(if number.is_sign_negative() { "-" } else { "" });
    // How many digits are before the decimal point.
    let whole = match exponent {
        0..14 => exponent as usize + 1,
        -4..0 => {
            text.push_str("0.");
            text.extend((1..-exponent).map(|_| '0'));
            text.push_str(&digits);
            return text;
        }
        _ => 1,
    };
    while digits.len() < whole {
        digits.push('0');
    }
    let (before, after) = digits.split_at(whole);
    text.push_str(before);
    if !after.is_empty() {
        text.push('.');
        text.push_str(after);
    }
    if !(0..14).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        let exponent = exponent.abs();
        text.push('e');
        text.push(sign);
        if exponent < 10 {
            text.push('0');
        }
        text.push_str(&exponent.to_string());
    }
    text
}

/// The text is a number that is too large, or too close to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutOfRange;

/// Parse the whole text as a number like `strtod` in glibc, with whitespace
/// around it. Returns `None` if it is something else.
pub(crate) fn parse_number(text: &[u8]) -> Result<Option<f64>, OutOfRange> {
    if text.is_empty() {
        return Ok(None);
    }
    let start = trim_start(text);
    let (negative, unsigned) = match start {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, start),
    };
    let parsed = match parse_name(unsigned) {
        Some(parsed) => Some(parsed),
        None => match parse_hexadecimal(unsigned)? {
            Some(parsed) => Some(parsed),
            None => parse_decimal(unsigned)?,
        },
    };
    // Upstream takes text with nothing but whitespace for a zero.
    let (number, rest) = parsed.unwrap_or((0.0, start));
    if !trim_start(rest).is_empty() {
        return Ok(None);
    }
    Ok(Some(if negative && !number.is_nan() {
        -number
    } else {
        number
    }))
}

/// Skip whitespace.
fn trim_start(text: &[u8]) -> &[u8] {
    let is_space = |byte| matches!(byte, b' ' | b'\t'..=b'\r');
    let end = text.iter().position(|&byte| !is_space(byte));
    &text[end.unwrap_or(text.len())..]
}

/// A number at the start of a text, and what comes after it.
type Parsed<'a> = Option<(f64, &'a [u8])>;

fn strip_name<'a>(text: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let (start, rest) = text.split_at_checked(name.len())?;
    start.eq_ignore_ascii_case(name.as_bytes()).then_some(rest)
}

fn parse_name(text: &[u8]) -> Parsed<'_> {
    if let Some(rest) = strip_name(text, "infinity").or_else(|| strip_name(text, "inf")) {
        return Some((f64::INFINITY, rest));
    }
    let rest = strip_name(text, "nan")?;
    // C lets the text choose the bits of the NaN. Other values are encoded in
    // them, so they are ignored here.
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    if let [b'(', name @ ..] = rest {
        let end = name.iter().position(|&byte| !is_name(byte));
        if let Some([b')', rest @ ..]) = end.map(|end| &name[end..]) {
            return Some((f64::NAN, rest));
        }
    }
    Some((f64::NAN, rest))
}

/// An exponent such as `e-5`. It is 0 if there is none.
fn parse_exponent(text: &[u8], letter: u8) -> (i64, &[u8]) {
    let (negative, digits) = match text {
        [first, ..] if !first.eq_ignore_ascii_case(&letter) => return (0, text),
        [_, b'-', digits @ ..] => (true, digits),
        [_, b'+', digits @ ..] | [_, digits @ ..] => (false, digits),
        [] => return (0, text),
    };
    let end = digits.iter().position(|byte| !byte.is_ascii_digit());
    let (digits, rest) = digits.split_at(end.unwrap_or(digits.len()));
    if digits.is_empty() {
        return (0, text);
    }
    let exponent = digits.iter().fold(0_i64, |exponent, digit| {
        let digit = i64::from(digit - b'0');
        exponent.saturating_mul(10).saturating_add(digit)
    });
    (if negative { -exponent } else { exponent }, rest)
}

/// How many digits are enough to round any number correctly, as no `f64` and no
/// number halfway between two of them has more than 767.
const MAX_DIGITS: usize = 770;

/// The number `0.digits * 10^exponent`. The digits neither start nor end with
/// zeros, so that the order of the fields is the order of the numbers.
#[derive(PartialEq, PartialOrd)]
struct Decimal {
    exponent: i64,
    digits: String,
}

impl Decimal {
    fn parse(text: &[u8]) -> Option<(Self, &[u8])> {
        let mut digits = String::new();
        let mut exponent = 0;
        let (mut any, mut point, mut is_longer) = (false, false, false);
        let mut rest = text;
        while let [byte, after @ ..] = rest {
            match byte {
                b'0'..=b'9' => {
                    any = true;
                    let leading_zero = *byte == b'0' && digits.is_empty();
                    if digits.len() == MAX_DIGITS {
                        is_longer |= *byte != b'0';
                    } else if !leading_zero {
                        digits.push(char::from(*byte));
                    }
                    exponent += match (point, leading_zero) {
                        (false, false) => 1,
                        (true, true) => -1,
                        _ => 0,
                    };
                }
                b'.' if !point => point = true,
                _ => break,
            }
            rest = after;
        }
        if !any {
            return None;
        }
        if is_longer {
            // Stands for all digits after it.
            digits.push('1');
        }
        digits.truncate(digits.trim_end_matches('0').len());
        let (written, rest) = parse_exponent(rest, b'e');
        let exponent = written.saturating_add(exponent);
        Some((Self { exponent, digits }, rest))
    }

    fn compare(&self, text: &str) -> Option<Ordering> {
        let (other, _) = Self::parse(text.as_bytes())?;
        self.partial_cmp(&other)
    }

    fn to_number(&self) -> Result<f64, OutOfRange> {
        if self.digits.is_empty() {
            return Ok(0.0);
        }
        let number = format!("0.{}e{}", self.digits, self.exponent)
            .parse()
            .unwrap_or(f64::INFINITY);
        let in_range = if number == f64::MIN_POSITIVE {
            // A quarter of the smallest subnormal number less. From there,
            // rounding to 53 bits gives a normal number.
            self.compare("2.225073858507201259573821257020768020077e-308") != Some(Ordering::Less)
        } else if number < f64::MIN_POSITIVE {
            // Subnormal numbers have to be exact. They have up to 767 digits.
            number > 0.0 && self.compare(&format!("{number:.766e}")) == Some(Ordering::Equal)
        } else {
            number.is_finite()
        };
        in_range.then_some(number).ok_or(OutOfRange)
    }
}

fn parse_decimal(text: &[u8]) -> Result<Parsed<'_>, OutOfRange> {
    match Decimal::parse(text) {
        Some((decimal, rest)) => Ok(Some((decimal.to_number()?, rest))),
        None => Ok(None),
    }
}

fn parse_hexadecimal(text: &[u8]) -> Result<Parsed<'_>, OutOfRange> {
    let Some(mut rest) = strip_name(text, "0x") else {
        return Ok(None);
    };
    // The number is `mantissa * 2^exponent`, or a bit more if it is inexact.
    let (mut mantissa, mut exponent, mut inexact) = (0_u64, 0_i64, false);
    let (mut any, mut point) = (false, false);
    while let [byte, after @ ..] = rest {
        if let Some(digit) = char::from(*byte).to_digit(16) {
            any = true;
            if mantissa >> 60 == 0 {
                mantissa = mantissa << 4 | u64::from(digit);
                exponent -= if point { 4 } else { 0 };
            } else {
                inexact |= digit != 0;
                exponent += if point { 0 } else { 4 };
            }
        } else if *byte == b'.' && !point {
            point = true;
        } else {
            break;
        }
        rest = after;
    }
    if !any {
        return Ok(None);
    }
    let (written, rest) = parse_exponent(rest, b'p');
    let exponent = exponent.saturating_add(written);
    Ok(Some((scale(mantissa, inexact, exponent)?, rest)))
}

/// Calculate `mantissa * 2^exponent`, rounding to even. If `inexact`, the
/// mantissa is actually a fraction larger.
fn scale(mantissa: u64, inexact: bool, exponent: i64) -> Result<f64, OutOfRange> {
    if mantissa == 0 {
        return Ok(0.0);
    }
    let shift = mantissa.leading_zeros();
    // The lowest bit stands for all that are cut off.
    let mantissa = u128::from(mantissa << shift) << 1 | u128::from(inexact);
    // The exponent of the highest bit.
    let exponent = exponent.saturating_add(63 - i64::from(shift));
    if exponent > 1023 {
        return Err(OutOfRange);
    }

    let round = |drop: u32| {
        let (kept, rest) = (mantissa >> drop, mantissa & ((1 << drop) - 1));
        let half = 1 << (drop - 1);
        let up = rest > half || rest == half && kept & 1 == 1;
        ((kept + u128::from(up)) as u64, rest == 0)
    };
    // All but 53 bits.
    let drop = 12;
    let (normal, _) = round(drop);
    if exponent >= -1022 {
        // Adding the highest bit, or carrying, increments the exponent.
        let number = f64::from_bits((((exponent + 1022) as u64) << 52) + normal);
        return if number.is_finite() {
            Ok(number)
        } else {
            Err(OutOfRange)
        };
    }
    let missing = (-1022_i64).saturating_sub(exponent).min(64) as u32;
    let (subnormal, exact) = round(drop + missing);
    let becomes_normal = missing == 1 && normal == 1 << 53;
    if exact || becomes_normal {
        Ok(f64::from_bits(subnormal))
    } else {
        Err(OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_14_significant_digits() {
        for (number, text) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (-123.0, "-123"),
            (12.34, "12.34"),
            (0.1 + 0.2, "0.3"),
            (1.0 / 3.0, "0.33333333333333"),
            (-2.0 / 3.0, "-0.66666666666667"),
            (core::f64::consts::PI, "3.1415926535898"),
            (99_999_999_999_999.0, "99999999999999"),
            (-99_999_999_999_999.0, "-99999999999999"),
            (1e14, "1e+14"),
            (123_456_789_012_345.0, "1.2345678901234e+14"),
            (9_007_199_254_740_991.0, "9.007199254741e+15"),
            (0.0001, "0.0001"),
            (0.000_123_456, "0.000123456"),
            (0.00001, "1e-05"),
            (-1.5e-7, "-1.5e-07"),
            (1e100, "1e+100"),
            (1e-100, "1e-100"),
            (f64::MAX, "1.7976931348623e+308"),
            (f64::MIN_POSITIVE, "2.2250738585072e-308"),
            (5e-324, "4.9406564584125e-324"),
        ] {
            assert_eq!(number_to_string(number), text);
        }
    }

    #[test]
    fn halfway_cases_round_to_even_and_carry() {
        for (number, text) in [
            (12_345_678_901_234.5, "12345678901234"),
            (12_345_678_901_235.5, "12345678901236"),
            (1_234_567_890_123.25, "1234567890123.2"),
            (1_234_567_890_123.75, "1234567890123.8"),
            (99_999_999_999_999.5, "1e+14"),
            (9.999_999_999_999_99, "10"),
            (0.000_099_999_999_999_999_99, "0.0001"),
        ] {
            assert_eq!(number_to_string(number), text);
        }
    }

    #[test]
    fn numbers_that_are_not_finite_have_names() {
        assert_eq!(number_to_string(f64::NAN), "nan");
        assert_eq!(number_to_string(-f64::NAN), "nan");
        assert_eq!(number_to_string(f64::INFINITY), "infinity");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-infinity");
    }

    /// Compares the bits, which tells zeros and NaNs apart.
    #[track_caller]
    fn check(text: &str, expected: Result<Option<f64>, OutOfRange>) {
        let bits = |result: Result<Option<f64>, _>| result.map(|n| n.map(f64::to_bits));
        assert_eq!(
            bits(parse_number(text.as_bytes())),
            bits(expected),
            "{text:?}"
        );
    }

    #[test]
    fn decimal_numbers_are_parsed() {
        for (text, number) in [
            ("123", 123.0),
            ("+5", 5.0),
            ("-0", -0.0),
            ("-0.0001", -0.0001),
            (".5", 0.5),
            ("5.", 5.0),
            ("007", 7.0),
            ("1e3", 1000.0),
            ("1.5E+3", 1500.0),
            ("25e-1", 2.5),
            ("9007199254740993", 9_007_199_254_740_992.0),
            ("1.7976931348623157e308", f64::MAX),
            ("0e99999999999999999999", 0.0),
            ("-0.000e-99999999999999999999", -0.0),
        ] {
            check(text, Ok(Some(number)));
        }
    }

    #[test]
    fn long_numbers_with_large_exponents_are_exact() {
        let zeros = "0".repeat(700_000);
        check(&std::format!("1{zeros}e-700000"), Ok(Some(1.0)));
        check(&std::format!("0.{zeros}25e700001"), Ok(Some(2.5)));
    }

    #[test]
    fn all_digits_of_long_numbers_count() {
        // Halfway between 1 and the next number, which rounds down.
        let halfway = "1.00000000000000011102230246251565404236316680908203125";
        for zeros in [0, 700, 800, 100_000] {
            let zeros = "0".repeat(zeros);
            let above = 1.0 + f64::EPSILON;
            check(&std::format!("{halfway}{zeros}"), Ok(Some(1.0)));
            check(&std::format!("{halfway}{zeros}1"), Ok(Some(above)));
            check(&std::format!("-{halfway}{zeros}10"), Ok(Some(-above)));
            check(&std::format!("1{zeros}e-{}", zeros.len()), Ok(Some(1.0)));
            let nines = zeros.replace('0', "9");
            check(&std::format!("0.{nines}9999999999999999999"), Ok(Some(1.0)));
            let exact = std::format!("{:.766e}", 5e-324).replace('e', &std::format!("{zeros}e"));
            check(&exact, Ok(Some(5e-324)));
            check(&exact.replace('e', "1e"), Err(OutOfRange));
        }
    }

    #[test]
    fn hexadecimal_numbers_are_parsed() {
        for (text, number) in [
            ("0x10", 16.0),
            ("-0XfF", -255.0),
            ("0x.8", 0.5),
            ("0x1.", 1.0),
            ("-0x1.8p1", -3.0),
            ("0x1P-2", 0.25),
            ("0x00000000000000000000001", 1.0),
            ("0x100000000000000000000", 2f64.powi(80)),
            ("0x0p99999999999999999999", 0.0),
            // Halfway cases, and just above.
            ("0x20000000000001", 9_007_199_254_740_992.0),
            ("0x20000000000003", 9_007_199_254_740_996.0),
            ("0x20000000000001.0000000000000001", 9_007_199_254_740_994.0),
            ("0x1.fffffffffffff7p1023", f64::MAX),
            ("0x1p-1074", 5e-324),
            ("0x1p-1022", f64::MIN_POSITIVE),
        ] {
            check(text, Ok(Some(number)));
        }
    }

    #[test]
    fn names_are_parsed_in_any_case() {
        check("inf", Ok(Some(f64::INFINITY)));
        check("-INFinity", Ok(Some(f64::NEG_INFINITY)));
        for text in ["nan", "-NaN", "nan()", "nan(0x4000000000001)", "nan(ab_1)"] {
            check(text, Ok(Some(f64::NAN)));
        }
    }

    #[test]
    fn whitespace_around_a_number_is_ignored() {
        check(" \t\n\x0b\x0c\r12 \t\n\x0b\x0c\r", Ok(Some(12.0)));
        // As upstream does it.
        check(" ", Ok(Some(0.0)));
    }

    #[test]
    fn other_text_is_not_a_number() {
        for text in [
            "",
            "test1",
            "1.2suffix",
            "1 2",
            "1_000",
            ".",
            "-",
            "+-5",
            "- 5",
            "1e",
            "1e+",
            "1.2.3",
            "0x",
            "0x.",
            "0xg",
            "0x1p",
            "infin",
            "nan(",
            "nan(-)",
            "\0",
            "12\0",
            "12 \x003",
            "1\u{a0}",
        ] {
            check(text, Ok(None));
        }
    }

    #[test]
    fn numbers_out_of_range_are_an_error() {
        for text in [
            "1e309",
            "-1e309",
            "1.7976931348623159e308",
            "1e99999999999999999999",
            "0x1p1024",
            "0x1.fffffffffffff8p1023",
            "0x1p99999999999999999999",
            // Even with something else behind it.
            "1e309x",
            // Too close to zero.
            "1e-400",
            "1e-99999999999999999999",
            "0x1p-1075",
            "0x1p-99999999999999999999",
        ] {
            check(text, Err(OutOfRange));
        }
    }

    #[test]
    fn subnormal_numbers_have_to_be_exact() {
        let exact = std::format!("{:.766e}", 5e-324);
        check(&exact, Ok(Some(5e-324)));
        check(&exact.replace('4', "5"), Err(OutOfRange));
        check("5e-324", Err(OutOfRange));
        check("1e-310", Err(OutOfRange));
        check("0x1.8p-1074", Err(OutOfRange));
    }

    #[test]
    fn numbers_may_round_up_to_the_smallest_normal_one() {
        let smallest = f64::MIN_POSITIVE;
        check("2.2250738585072014e-308", Ok(Some(smallest)));
        check("2.2250738585072013e-308", Ok(Some(smallest)));
        check("0x1.fffffffffffff8p-1023", Ok(Some(smallest)));
        // These are subnormal even when rounded to 53 bits.
        check("2.2250738585072012e-308", Err(OutOfRange));
        check("0x1.fffffffffffff7p-1023", Err(OutOfRange));
    }
}
