//! Methods of `String`.
//!
//! Strings are arrays of bytes. They usually are UTF-8, but don't have to be.

use alloc::format;
use alloc::vec::Vec;

use crate::builtins::receiver;
use crate::builtins::slice::Slice;
use crate::heap::{Range, Str};
use crate::value::{Id, Value};
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.string;
    vm.static_primitive(class, "fromCodePoint(_)", from_code_point);
    vm.static_primitive(class, "fromByte(_)", from_byte);
    vm.primitive(class, "+(_)", plus);
    vm.primitive(class, "[_]", subscript);
    vm.primitive(class, "byteAt_(_)", byte_at);
    vm.primitive(class, "byteCount_", byte_count);
    vm.primitive(class, "codePointAt_(_)", code_point_at);
    vm.primitive(class, "contains(_)", contains);
    vm.primitive(class, "endsWith(_)", ends_with);
    vm.primitive(class, "indexOf(_)", index_of);
    vm.primitive(class, "indexOf(_,_)", index_of_from);
    vm.primitive(class, "iterate(_)", iterate);
    vm.primitive(class, "iterateByte_(_)", iterate_byte);
    vm.primitive(class, "iteratorValue(_)", iterator_value);
    vm.primitive(class, "startsWith(_)", starts_with);
    vm.primitive(class, "toString", |_, this, _, _| Ok(this));
}

/// Check that an argument is a string. `what` is its name in the error.
#[inline(always)]
pub(crate) fn expect_string(vm: &mut Vm, value: Value, what: &str) -> Result<Id<Str>, Raised> {
    match value.as_object() {
        Some(string) => Ok(string),
        None => not_a_string(vm, what),
    }
}

#[cold]
fn not_a_string<T>(vm: &mut Vm, what: &str) -> Result<T, Raised> {
    vm.raise(&format!("{what} must be a string."))
}

#[inline(always)]
fn bytes(vm: &Vm, string: Id<Str>) -> &[u8] {
    &vm.heap.str(string).bytes
}

fn from_code_point(vm: &mut Vm, _: Value, code_point: Value, _: Value) -> Result<Value, Raised> {
    let code_point = vm.expect_integer(code_point, "Code point")?;
    if code_point < 0.0 {
        return vm.raise("Code point cannot be negative.");
    }
    if code_point > f64::from(MAX_CODE_POINT) {
        return vm.raise("Code point cannot be greater than 0x10ffff.");
    }
    let mut encoded = Vec::with_capacity(4);
    encode(code_point as u32, &mut encoded);
    vm.heap.try_string(&encoded)
}

fn from_byte(vm: &mut Vm, _: Value, byte: Value, _: Value) -> Result<Value, Raised> {
    let byte = vm.expect_integer(byte, "Byte")?;
    if byte < 0.0 {
        return vm.raise("Byte cannot be negative.");
    }
    if byte > 255.0 {
        return vm.raise("Byte cannot be greater than 0xff.");
    }
    vm.heap.try_string(&[byte as u8])
}

fn plus(vm: &mut Vm, this: Value, other: Value, _: Value) -> Result<Value, Raised> {
    let (left, right) = (receiver(this), expect_string(vm, other, "Right operand")?);
    let len = bytes(vm, left).len() + bytes(vm, right).len();
    vm.spend_work(len);
    let mut sum = vm.heap.with_capacity(len)?;
    sum.extend_from_slice(bytes(vm, left));
    sum.extend_from_slice(bytes(vm, right));
    new_string(vm, sum)
}

fn new_string(vm: &mut Vm, bytes: Vec<u8>) -> Result<Value, Raised> {
    Ok(vm.heap.try_new_str(Str::new(bytes.into()))?.into())
}

fn subscript(vm: &mut Vm, this: Value, index: Value, _: Value) -> Result<Value, Raised> {
    let string = receiver(this);
    if index.is_number() {
        return character_at(vm, string, index, "Subscript");
    }
    let Some(range) = index.as_object::<Range>() else {
        return vm.raise("Subscript must be a number or a range.");
    };
    let slice = Slice::new(vm, range, bytes(vm, string).len())?;
    substring(vm, string, slice)
}

/// The characters that start in the slice.
///
/// Upstream makes room for bytes that aren't valid, but doesn't set them. Here
/// they become NULs at the end.
fn substring(vm: &mut Vm, string: Id<Str>, slice: Slice) -> Result<Value, Raised> {
    vm.spend_work(slice.count);
    if !slice.backwards {
        let mut copy = vm.heap.with_capacity(slice.count)?;
        let source = &bytes(vm, string)[slice.start..][..slice.count];
        if core::str::from_utf8(source).is_ok() {
            copy.extend_from_slice(source);
            return new_string(vm, copy);
        }
    }
    // This goes through each character twice.
    vm.spend_work(slice.count * 8);
    let source = bytes(vm, string);
    let len = slice
        .indices()
        .map(|index| encoded_len(source[index]))
        .sum();
    let mut characters = vm.heap.with_capacity(len)?;
    let source = bytes(vm, string);
    for index in slice.indices() {
        if let Some(code_point) = decode(&source[index..]) {
            encode(code_point, &mut characters);
        }
    }
    characters.resize(len, 0);
    new_string(vm, characters)
}

fn iterator_value(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    character_at(vm, receiver(this), iterator, "Iterator")
}

/// The character that starts at a byte, or that byte if none does.
fn character_at(vm: &mut Vm, string: Id<Str>, index: Value, what: &str) -> Result<Value, Raised> {
    let index = vm.expect_index(index, bytes(vm, string).len(), what)?;
    let source = &bytes(vm, string)[index..];
    let mut character = Vec::with_capacity(4);
    if let Some(code_point) = decode(source) {
        encode(code_point, &mut character);
    }
    if character.is_empty() {
        character.push(source[0]);
    }
    vm.heap.try_string(&character)
}

fn byte_at(vm: &mut Vm, this: Value, index: Value, _: Value) -> Result<Value, Raised> {
    let string = receiver(this);
    let index = vm.expect_index(index, bytes(vm, string).len(), "Index")?;
    Ok(Value::number(f64::from(bytes(vm, string)[index])))
}

fn byte_count(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(number(bytes(vm, receiver(this)).len()))
}

fn number(index: usize) -> Value {
    Value::number(index as f64)
}

/// -1 if no character starts there.
fn code_point_at(vm: &mut Vm, this: Value, index: Value, _: Value) -> Result<Value, Raised> {
    let string = receiver(this);
    let index = vm.expect_index(index, bytes(vm, string).len(), "Index")?;
    let code_point = decode(&bytes(vm, string)[index..]);
    Ok(Value::number(code_point.map_or(-1.0, f64::from)))
}

fn contains(vm: &mut Vm, this: Value, needle: Value, _: Value) -> Result<Value, Raised> {
    let needle = expect_string(vm, needle, "Argument")?;
    let found = find(vm, bytes(vm, receiver(this)), bytes(vm, needle));
    Ok(Value::bool(found.is_some()))
}

fn starts_with(vm: &mut Vm, this: Value, prefix: Value, _: Value) -> Result<Value, Raised> {
    let prefix = expect_string(vm, prefix, "Argument")?;
    vm.spend_work(bytes(vm, prefix).len());
    let string = bytes(vm, receiver(this));
    Ok(Value::bool(string.starts_with(bytes(vm, prefix))))
}

fn ends_with(vm: &mut Vm, this: Value, suffix: Value, _: Value) -> Result<Value, Raised> {
    let suffix = expect_string(vm, suffix, "Argument")?;
    vm.spend_work(bytes(vm, suffix).len());
    let string = bytes(vm, receiver(this));
    Ok(Value::bool(string.ends_with(bytes(vm, suffix))))
}

fn index_of(vm: &mut Vm, this: Value, needle: Value, _: Value) -> Result<Value, Raised> {
    let needle = expect_string(vm, needle, "Argument")?;
    let found = find(vm, bytes(vm, receiver(this)), bytes(vm, needle));
    Ok(found.map_or(Value::number(-1.0), number))
}

fn index_of_from(vm: &mut Vm, this: Value, needle: Value, start: Value) -> Result<Value, Raised> {
    let string = receiver(this);
    let needle = expect_string(vm, needle, "Argument")?;
    let start = vm.expect_index(start, bytes(vm, string).len(), "Start")?;
    let found = find(vm, &bytes(vm, string)[start..], bytes(vm, needle));
    Ok(found.map_or(Value::number(-1.0), |index| number(start + index)))
}

/// Where `needle` first occurs.
fn find(vm: &Vm, haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let found = search(haystack, needle);
    // Some take much longer than others that are as long.
    vm.spend_work((found.unwrap_or(haystack.len()) + needle.len()) * 4);
    found
}

/// Uses the Boyer-Moore-Horspool algorithm.
fn search(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let Some((&last, rest)) = needle.split_last() else {
        return Some(0);
    };
    if rest.is_empty() {
        return haystack.iter().position(|&byte| byte == last);
    }
    // How far to move on, given the byte in the haystack where the needle ends:
    // until the needle has that byte in the same place. Less is also correct, so
    // a byte is enough for each.
    let mut shifts = [needle.len().min(255) as u8; 256];
    for (index, &byte) in rest.iter().enumerate() {
        shifts[usize::from(byte)] = (rest.len() - index).min(255) as u8;
    }
    let mut start = 0;
    let mut compared = 0;
    while let Some(window) = haystack.get(start..start + needle.len()) {
        let end = window[rest.len()];
        if end == last {
            if window[..rest.len()] == *rest {
                return Some(start);
            }
            compared += needle.len();
            if compared > 8 * haystack.len() {
                // This is as good as endless if both strings are long and repetitive.
                return Some(start + search_repetitive(&haystack[start..], needle)?);
            }
        }
        start += usize::from(shifts[usize::from(end)]);
    }
    None
}

/// The same, in time that is proportional to the length of both, and without
/// allocating. Uses the Two-Way algorithm by Crochemore and Perrin.
#[cold]
fn search_repetitive(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (start, period) = largest_suffix(needle, |a, b| a < b);
    let (other_start, other_period) = largest_suffix(needle, |a, b| a > b);
    // Where the needle is split. If the part after it matches, but not the one before
    // it, the needle can move by its period.
    let (split, period) = if start > other_start {
        (start, period)
    } else {
        (other_start, other_period)
    };
    let is_periodic = needle[period..].starts_with(&needle[..split]);
    let period = if is_periodic {
        period
    } else {
        // At most the real one.
        split.max(needle.len() - split) + 1
    };
    let mut start = 0;
    // How many bytes at the start are known to match, from before the last move.
    let mut known = 0;
    while let Some(window) = haystack.get(start..start + needle.len()) {
        let is_wrong = |&index: &usize| window[index] != needle[index];
        if let Some(wrong) = (split.max(known)..needle.len()).find(is_wrong) {
            start += wrong - split + 1;
            known = 0;
        } else if (known..split).any(|index| is_wrong(&index)) {
            start += period;
            known = if is_periodic {
                needle.len() - period
            } else {
                0
            };
        } else {
            return Some(start);
        }
    }
    None
}

/// Where the suffix starts that is the last one in the order of `is_less`, and its
/// period.
fn largest_suffix(text: &[u8], is_less: fn(u8, u8) -> bool) -> (usize, usize) {
    let (mut start, mut other, mut same, mut period) = (0, 1, 0, 1);
    while let Some(&byte) = text.get(other + same) {
        let best = text[start + same];
        if is_less(byte, best) {
            other += same + 1;
            same = 0;
            period = other - start;
        } else if byte == best {
            same += 1;
            if same == period {
                other += period;
                same = 0;
            }
        } else {
            start = other;
            other += 1;
            same = 0;
            period = 1;
        }
    }
    (start, period)
}

fn iterate(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let string = receiver(this);
    let mut next = next_index(vm, string, iterator)?;
    if iterator != Value::NULL {
        // Skip the rest of the character.
        let bytes = bytes(vm, string);
        next = next.and_then(|next| {
            let found = (next..bytes.len()).find(|&index| !is_continuation(bytes[index]));
            vm.spend_work(found.unwrap_or(bytes.len()) - next);
            found
        });
    }
    Ok(next.map_or(Value::FALSE, number))
}

fn iterate_byte(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let next = next_index(vm, receiver(this), iterator)?;
    Ok(next.map_or(Value::FALSE, number))
}

/// The index of the byte after an iterator, or of the first one for `null`.
fn next_index(vm: &mut Vm, string: Id<Str>, iterator: Value) -> Result<Option<usize>, Raised> {
    let next = if iterator == Value::NULL {
        0
    } else {
        let index = vm.expect_integer(iterator, "Iterator")?;
        if index < 0.0 || index > f64::from(u32::MAX) {
            return Ok(None);
        }
        // Wraps around like in upstream.
        (index as u32).wrapping_add(1) as usize
    };
    Ok((next < bytes(vm, string).len()).then_some(next))
}

const MAX_CODE_POINT: u32 = 0x10ffff;

fn is_continuation(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// The length of the character that starts with this byte, or 0 if none does.
fn encoded_len(byte: u8) -> usize {
    match byte {
        0x80..=0xbf => 0,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

/// Decode the first character of `bytes`, which must not be empty.
///
/// Unlike in Rust, this can be a surrogate, encoded in more bytes than necessary,
/// or greater than the largest code point.
fn decode(bytes: &[u8]) -> Option<u32> {
    let first = bytes[0];
    let bits = match first {
        0..=0x7f => return Some(u32::from(first)),
        0xc0..=0xdf => first & 0x1f,
        0xe0..=0xef => first & 0x0f,
        0xf0..=0xf7 => first & 0x07,
        _ => return None,
    };
    let rest = bytes.get(1..encoded_len(first))?;
    rest.iter().try_fold(u32::from(bits), |value, &byte| {
        is_continuation(byte).then_some(value << 6 | u32::from(byte & 0x3f))
    })
}

/// Append a code point, which may be a surrogate. Appends nothing if it is too
/// large.
fn encode(code_point: u32, bytes: &mut Vec<u8>) {
    let continuation = |shift: u32| 0x80 | (code_point >> shift & 0x3f) as u8;
    match code_point {
        0..=0x7f => bytes.push(code_point as u8),
        0x80..=0x7ff => bytes.extend([0xc0 | (code_point >> 6) as u8, continuation(0)]),
        0x800..=0xffff => bytes.extend([
            0xe0 | (code_point >> 12) as u8,
            continuation(6),
            continuation(0),
        ]),
        0x10000..=MAX_CODE_POINT => bytes.extend([
            0xf0 | (code_point >> 18) as u8,
            continuation(12),
            continuation(6),
            continuation(0),
        ]),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    /// The result of a method, with a string as its bytes.
    #[derive(Debug, PartialEq)]
    enum Output {
        Bytes(Vec<u8>),
        Value(Value),
        Error(String),
    }

    fn b(bytes: &[u8]) -> Output {
        Output::Bytes(bytes.into())
    }

    fn n(number: f64) -> Output {
        Output::Value(Value::number(number))
    }

    fn error(message: &str) -> Output {
        Output::Error(message.into())
    }

    const FALSE: Output = Output::Value(Value::FALSE);
    const TRUE: Output = Output::Value(Value::TRUE);

    enum Arg<'a> {
        Text(&'a [u8]),
        Number(f64),
        /// Both ends are included.
        Range(f64, f64),
        Null,
    }
    use Arg::{Null, Number, Text};

    fn run(string: Option<&[u8]>, signature: &str, args: &[Arg]) -> Output {
        let mut vm = Vm::bare(Config::default());
        let receiver = match string {
            Some(bytes) => vm.heap.string(bytes),
            None => vm.core.string.into(),
        };
        let mut values = Vec::new();
        for arg in args {
            values.push(match *arg {
                Text(bytes) => vm.heap.string(bytes),
                Number(number) => Value::number(number),
                Arg::Range(from, to) => {
                    let inclusive = true;
                    let range = Range {
                        from,
                        to,
                        inclusive,
                    };
                    vm.heap.new_range(range).into()
                }
                Null => Value::NULL,
            });
        }
        match call(&mut vm, receiver, signature, &values) {
            Ok(value) => match vm.bytes(value) {
                Some(bytes) => b(bytes),
                None => Output::Value(value),
            },
            Err(message) => Output::Error(message),
        }
    }

    fn on(string: &[u8], signature: &str, args: &[Arg]) -> Output {
        run(Some(string), signature, args)
    }

    #[test]
    fn strings_are_made_from_code_points() {
        let from = |code_point| run(None, "fromCodePoint(_)", &[Number(code_point)]);
        assert_eq!(from(0.0), b(b"\0"));
        assert_eq!(from(f64::from(0x7f)), b(b"\x7f"));
        assert_eq!(from(f64::from(0x80)), b("\u{80}".as_bytes()));
        assert_eq!(from(f64::from(0x7ff)), b("\u{7ff}".as_bytes()));
        assert_eq!(from(f64::from(0x800)), b("\u{800}".as_bytes()));
        assert_eq!(from(f64::from(0xd800)), b(b"\xed\xa0\x80"));
        assert_eq!(from(f64::from(0xffff)), b("\u{ffff}".as_bytes()));
        assert_eq!(from(f64::from(0x10000)), b("\u{10000}".as_bytes()));
        assert_eq!(from(f64::from(0x10ffff)), b("\u{10ffff}".as_bytes()));
        for code_point in [f64::from(0x110000), 1e300, f64::INFINITY] {
            let message = "Code point cannot be greater than 0x10ffff.";
            assert_eq!(from(code_point), error(message));
        }
        assert_eq!(from(-1.0), error("Code point cannot be negative."));
        assert_eq!(from(0.5), error("Code point must be an integer."));
        assert_eq!(
            run(None, "fromCodePoint(_)", &[Null]),
            error("Code point must be a number.")
        );
    }

    #[test]
    fn strings_are_made_from_bytes() {
        let from = |byte| run(None, "fromByte(_)", &[Number(byte)]);
        assert_eq!(from(0.0), b(b"\0"));
        assert_eq!(from(255.0), b(b"\xff"));
        assert_eq!(from(256.0), error("Byte cannot be greater than 0xff."));
        assert_eq!(from(-1.0), error("Byte cannot be negative."));
        assert_eq!(from(f64::NAN), error("Byte must be an integer."));
    }

    #[test]
    fn strings_are_joined() {
        assert_eq!(on(b"a\0", "+(_)", &[Text(b"\xffb")]), b(b"a\0\xffb"));
        assert_eq!(on(b"", "+(_)", &[Text(b"")]), b(b""));
        assert_eq!(
            on(b"a", "+(_)", &[Number(1.0)]),
            error("Right operand must be a string.")
        );
        assert_eq!(on(b"a\0b", "toString", &[]), b(b"a\0b"));
    }

    #[test]
    fn a_subscript_is_a_character_or_a_byte() {
        let string = "aé\u{10348}".as_bytes();
        for (signature, what) in [("[_]", "Subscript"), ("iteratorValue(_)", "Iterator")] {
            let at = |string, index| on(string, signature, &[Number(index)]);
            assert_eq!(at(string, 0.0), b(b"a"));
            assert_eq!(at(string, 1.0), b("é".as_bytes()));
            assert_eq!(at(string, 2.0), b(b"\xa9"));
            assert_eq!(at(string, -4.0), b("\u{10348}".as_bytes()));
            assert_eq!(at(string, 7.0), error(&format!("{what} out of bounds.")));
            assert_eq!(
                at(string, 0.5),
                error(&format!("{what} must be an integer."))
            );
            // Truncated, invalid, too long, a surrogate, and too large.
            assert_eq!(at(b"\xe2\x82", 0.0), b(b"\xe2"));
            assert_eq!(at(b"\xe2a\x82", 0.0), b(b"\xe2"));
            assert_eq!(at(b"\xff", 0.0), b(b"\xff"));
            assert_eq!(at(b"\xc1\xa1", 0.0), b(b"a"));
            assert_eq!(at(b"\xed\xa0\x80", 0.0), b(b"\xed\xa0\x80"));
            assert_eq!(at(b"\xf7\xbf\xbf\xbf", 0.0), b(b"\xf7"));
        }
        assert_eq!(
            on(b"a", "[_]", &[Text(b"a")]),
            error("Subscript must be a number or a range.")
        );
    }

    #[test]
    fn a_range_selects_the_characters_that_start_in_it() {
        let select = |string, from, to| on(string, "[_]", &[Arg::Range(from, to)]);
        let string = "aéb".as_bytes();
        assert_eq!(select(string, 0.0, -1.0), b(string));
        assert_eq!(select(string, -1.0, 0.0), b("béa".as_bytes()));
        assert_eq!(select(string, 0.0, 1.0), b("aé".as_bytes()));
        assert_eq!(select(string, 2.0, 3.0), b(b"b"));
        assert_eq!(select(string, 2.0, 2.0), b(b""));
        assert_eq!(select(string, 4.0, -1.0), b(b""));
        assert_eq!(select(b"", 0.0, -1.0), b(b""));
        assert_eq!(select(string, 0.0, 4.0), error("Range end out of bounds."));
        // The length is upstream's, whose last bytes are not initialized.
        assert_eq!(select(b"a\xffb", 0.0, 2.0), b(b"ab\0"));
        assert_eq!(select(b"\xc0\x80a", 0.0, 2.0), b(b"\0a\0"));
        assert_eq!(select(b"a\xe2\x82", 1.0, 2.0), b(b"\0\0\0"));
    }

    #[test]
    fn bytes_and_code_points_are_read() {
        let string = b"a\xc3\xa9\xff";
        let byte = |index| on(string, "byteAt_(_)", &[Number(index)]);
        assert_eq!(byte(0.0), n(97.0));
        assert_eq!(byte(-1.0), n(255.0));
        assert_eq!(byte(4.0), error("Index out of bounds."));
        assert_eq!(on(string, "byteCount_", &[]), n(4.0));

        let code_point = |index| on(string, "codePointAt_(_)", &[Number(index)]);
        assert_eq!(code_point(1.0), n(233.0));
        assert_eq!(code_point(2.0), n(-1.0));
        assert_eq!(code_point(3.0), n(-1.0));
        assert_eq!(code_point(-5.0), error("Index out of bounds."));
        assert_eq!(
            on(b"\xf7\xbf\xbf\xbf", "codePointAt_(_)", &[Number(0.0)]),
            n(2097151.0)
        );
    }

    #[test]
    fn iteration_stops_at_each_character() {
        let string = b"a\xc3\xa9\xffb";
        let visit = |string, signature| {
            let mut visited = Vec::new();
            let mut output = on(string, signature, &[Null]);
            while let Output::Value(value) = output {
                let Some(index) = value.as_number() else {
                    break;
                };
                visited.push(index);
                output = on(string, signature, &[Number(index)]);
            }
            assert_eq!(output, FALSE);
            visited
        };
        assert_eq!(visit(string, "iterate(_)"), [0.0, 1.0, 3.0, 4.0]);
        assert_eq!(visit(string, "iterateByte_(_)"), [0.0, 1.0, 2.0, 3.0, 4.0]);
        // Starts at the first byte even if no character does.
        assert_eq!(visit(b"\x80\x80a", "iterate(_)"), [0.0, 2.0]);
        assert_eq!(visit(b"\x80", "iterate(_)"), [0.0]);

        for signature in ["iterate(_)", "iterateByte_(_)"] {
            assert_eq!(visit(b"", signature), []);
            let next = |iterator| on(b"abc", signature, &[iterator]);
            assert_eq!(next(Number(-1.0)), FALSE);
            assert_eq!(next(Number(2.0)), FALSE);
            assert_eq!(next(Number(1e6)), FALSE);
            assert_eq!(next(Number(f64::INFINITY)), FALSE);
            assert_eq!(next(Number(4294967295.0)), n(0.0));
            assert_eq!(next(Number(-0.5)), error("Iterator must be an integer."));
            assert_eq!(next(Text(b"")), error("Iterator must be a number."));
        }
    }

    #[test]
    fn strings_are_searched() {
        let string = b"abc\0abd\xff\xff";
        for (needle, index) in [
            (&b""[..], 0.0),
            (b"a", 0.0),
            (b"\0", 3.0),
            (b"abd", 4.0),
            (b"\xff\xff", 7.0),
            (b"abe", -1.0),
            (b"abc\0abd\xff\xff!", -1.0),
        ] {
            assert_eq!(on(string, "indexOf(_)", &[Text(needle)]), n(index));
            let found = Output::Value(Value::bool(index >= 0.0));
            assert_eq!(on(string, "contains(_)", &[Text(needle)]), found);
        }
        let from = |needle, start| on(string, "indexOf(_,_)", &[needle, Number(start)]);
        assert_eq!(from(Text(b"ab"), 0.0), n(0.0));
        assert_eq!(from(Text(b"ab"), 1.0), n(4.0));
        assert_eq!(from(Text(b"ab"), -5.0), n(4.0));
        assert_eq!(from(Text(b"ab"), 5.0), n(-1.0));
        assert_eq!(from(Text(b""), 5.0), n(5.0));
        assert_eq!(from(Text(b""), 9.0), error("Start out of bounds."));
        assert_eq!(from(Null, 9.0), error("Argument must be a string."));
        assert_eq!(on(b"", "indexOf(_)", &[Text(b"")]), n(0.0));
    }

    #[test]
    fn search_finds_what_a_simple_search_finds() {
        // All strings of up to 10 letters from an alphabet of 2, and needles that
        // are longer than the largest shift.
        let strings = |max: u32| {
            (0..=max).flat_map(|len| {
                (0..1u32 << len).map(move |bits| {
                    let letter = |index| b'a' + (bits >> index & 1) as u8;
                    (0..len).map(letter).collect::<Vec<_>>()
                })
            })
        };
        let simple = |haystack: &[u8], needle: &[u8]| {
            (0..=haystack.len()).find(|&start| haystack[start..].starts_with(needle))
        };
        for haystack in strings(10) {
            for needle in strings(7) {
                let expected = simple(&haystack, &needle);
                assert_eq!(search(&haystack, &needle), expected);
                if !needle.is_empty() {
                    assert_eq!(search_repetitive(&haystack, &needle), expected);
                }
            }
        }
        let haystack: Vec<_> = (0..2000u32).map(|i| (i * i / 7) as u8).collect();
        for len in [254, 255, 256, 257, 600] {
            for start in [0, 1, 300, 2000 - len] {
                let needle = &haystack[start..start + len];
                assert_eq!(search(&haystack, needle), simple(&haystack, needle));
            }
        }
    }

    #[test]
    fn searching_long_repetitive_strings_takes_no_time() {
        let mut haystack = std::vec![b'a'; 4_000_000];
        let mut needle = std::vec![b'a'; 1_000_000];
        let end = needle.len() - 2;
        needle[end] = b'b';
        assert_eq!(search(&haystack, &needle), None);
        let end = haystack.len() - 2;
        haystack[end] = b'b';
        assert_eq!(search(&haystack, &needle), Some(3_000_000));
    }

    #[test]
    fn prefixes_and_suffixes() {
        for (string, prefix, suffix) in [
            (&b"ab"[..], TRUE, FALSE),
            (b"ba", FALSE, TRUE),
            (b"a", TRUE, TRUE),
            (b"", FALSE, FALSE),
        ] {
            assert_eq!(on(string, "startsWith(_)", &[Text(b"a")]), prefix);
            assert_eq!(on(string, "endsWith(_)", &[Text(b"a")]), suffix);
            for signature in ["startsWith(_)", "endsWith(_)"] {
                assert_eq!(on(string, signature, &[Text(b"")]), TRUE);
            }
        }
        for signature in ["startsWith(_)", "endsWith(_)", "contains(_)", "indexOf(_)"] {
            assert_eq!(
                on(b"a", signature, &[Null]),
                error("Argument must be a string.")
            );
        }
    }

    #[test]
    fn huge_strings_are_an_error() {
        let mut vm = Vm::bare(Config::default());
        vm.heap.set_max(vm.heap.memory() + 1200);
        let mut string = vm.string("ab");
        let error = loop {
            match call(&mut vm, string, "+(_)", &[string]) {
                Ok(doubled) => string = doubled,
                Err(error) => break error,
            }
        };
        assert_eq!(error, "Out of memory.");
        assert_eq!(vm.bytes(string).map(<[u8]>::len), Some(512));
    }
}
