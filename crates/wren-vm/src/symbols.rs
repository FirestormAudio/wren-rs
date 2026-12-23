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

/// Numbers the signatures of all methods. A class has an array of methods, in
/// which this is the index.
pub(crate) struct Symbols {
    names: Vec<String>,
    numbers: HashMap<String, u16>,
}

impl Symbols {
    pub(crate) fn new() -> Self {
        let mut symbols = Self {
            names: Vec::new(),
            numbers: HashMap::new(),
        };
        for operator in OPERATORS {
            symbols.intern(operator);
        }
        symbols
    }

    /// The number of a signature such as `add(_)`.
    pub(crate) fn intern(&mut self, name: &str) -> u16 {
        if let Some(&number) = self.numbers.get(name) {
            return number;
        }
        let number = u16::try_from(self.names.len()).expect("too many different methods");
        self.names.push(name.into());
        self.numbers.insert(name.into(), number);
        number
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
    }
}
