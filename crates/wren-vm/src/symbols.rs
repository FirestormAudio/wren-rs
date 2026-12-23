//! Method numbers.

use alloc::string::String;
use alloc::vec::Vec;

use hashbrown::HashMap;

/// Operators have fixed numbers, so that the VM can recognize them.
pub(crate) const OPERATORS: [&str; 17] = [
    "+(_)",
    "-(_)",
    "*(_)",
    "/(_)",
    "%(_)",
    "<(_)",
    ">(_)",
    "<=(_)",
    ">=(_)",
    "==(_)",
    "!=(_)",
    "!",
    "-",
    "[_]",
    "[_]=(_)",
    "iterate(_)",
    "iteratorValue(_)",
];

/// The number of an operator.
pub(crate) const fn operator(name: &str) -> u16 {
    let mut number = 0;
    while number < OPERATORS.len() {
        let (operator, name) = (OPERATORS[number].as_bytes(), name.as_bytes());
        let mut same = 0;
        while same < name.len() && same < operator.len() && name[same] == operator[same] {
            same += 1;
        }
        if same == name.len() && same == operator.len() {
            return number as u16;
        }
        number += 1;
    }
    panic!("not an operator")
}

/// Numbers the signatures of all methods. A class has an array of methods, in
/// which this is the index.
///
/// They are never freed, as in upstream. There can be up to 65536.
pub(crate) struct Symbols {
    names: Vec<String>,
    numbers: HashMap<String, u16>,
    /// About how much memory the other fields use, in bytes.
    size: usize,
}

impl Symbols {
    pub(crate) fn new() -> Self {
        let mut symbols = Self {
            names: Vec::new(),
            numbers: HashMap::new(),
            size: 0,
        };
        for operator in OPERATORS {
            symbols.intern(operator);
        }
        symbols
    }

    /// The number of a signature such as `add(_)`.
    pub(crate) fn intern(&mut self, name: &str) -> u16 {
        self.try_intern(name).expect("too many different methods")
    }

    /// Returns `None` if there are too many different signatures.
    pub(crate) fn try_intern(&mut self, name: &str) -> Option<u16> {
        if let Some(&number) = self.numbers.get(name) {
            return Some(number);
        }
        let number = u16::try_from(self.names.len()).ok()?;
        self.names.push(name.into());
        self.numbers.insert(name.into(), number);
        self.size += 2 * (size_of::<String>() + name.len()) + 2 * size_of::<usize>();
        Some(number)
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }

    /// How many methods have a number.
    pub(crate) fn len(&self) -> usize {
        self.names.len()
    }

    pub(crate) fn name(&self, number: u16) -> &str {
        &self.names[usize::from(number)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_stable() {
        let mut symbols = Symbols::new();
        assert_eq!(symbols.intern("+(_)"), 0);
        let add = symbols.intern("add(_)");
        assert_eq!(usize::from(add), OPERATORS.len());
        assert_eq!(symbols.intern("add(_)"), add);
        assert_eq!(symbols.name(add), "add(_)");
        for name in OPERATORS {
            assert_eq!(symbols.intern(name), operator(name));
        }
    }
}
