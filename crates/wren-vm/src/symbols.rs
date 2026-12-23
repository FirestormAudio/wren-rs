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
/// There can be up to 65536. Collecting garbage frees those that nothing uses.
pub(crate) struct Symbols {
    /// Empty for numbers that are free.
    names: Vec<String>,
    numbers: HashMap<String, u16>,
    free: Vec<u16>,
    /// Which numbers are never freed, besides those before `first`.
    kept: Vec<u16>,
    first: usize,
    /// How many there can be until it makes sense to look for unused ones.
    threshold: usize,
    /// The bytes of all names, which are stored twice.
    text_size: usize,
}

const MAX: usize = 1 << 16;

impl Symbols {
    pub(crate) fn new() -> Self {
        let mut symbols = Self {
            names: Vec::new(),
            numbers: HashMap::new(),
            free: Vec::new(),
            kept: Vec::new(),
            first: 0,
            threshold: MAX,
            text_size: 0,
        };
        for operator in OPERATORS {
            symbols.intern(operator);
        }
        symbols.first = OPERATORS.len();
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
        let number = if let Some(number) = self.free.pop() {
            self.names[usize::from(number)] = name.into();
            number
        } else {
            let number = u16::try_from(self.names.len()).ok()?;
            self.names.push(name.into());
            number
        };
        self.numbers.insert(name.into(), number);
        self.text_size += name.len();
        Some(number)
    }

    /// About how much memory this uses, in bytes.
    pub(crate) fn size(&self) -> usize {
        // The table has one more byte for each entry, and is at most 7/8 full.
        let entry = size_of::<(String, u16)>() + 1;
        self.names.capacity() * size_of::<String>()
            + self.numbers.capacity() * 8 / 7 * entry
            + (self.free.capacity() + self.kept.capacity()) * size_of::<u16>()
            + 2 * self.text_size
    }

    /// All numbers are less than this.
    pub(crate) fn len(&self) -> usize {
        self.names.len()
    }

    /// Never free those that there are now.
    pub(crate) fn keep_all(&mut self) {
        self.first = self.names.len();
        self.set_threshold();
    }

    /// Never free this one.
    pub(crate) fn keep(&mut self, number: u16) {
        if usize::from(number) >= self.first {
            if let Err(index) = self.kept.binary_search(&number) {
                self.kept.insert(index, number);
            }
        }
    }

    /// Whether there are so many new ones that it makes sense to free some.
    pub(crate) fn should_sweep(&self) -> bool {
        self.numbers.len() >= self.threshold
    }

    fn set_threshold(&mut self) {
        let count = self.numbers.len();
        // Before there are too many, as code that needs a new one then fails.
        self.threshold = (count * 2).min(count + (MAX - count) / 2);
    }

    /// Free those that `mark_used` does not mark. It gets a bit for each number.
    pub(crate) fn sweep(&mut self, mark_used: impl FnOnce(&mut [u64])) {
        if self.numbers.len() == self.first {
            return;
        }
        let mut used = Vec::new();
        let words = self.names.len().div_ceil(64);
        // Without memory for this, all stay until the next time.
        if used.try_reserve_exact(words).is_err() {
            return;
        }
        used.resize(words, 0);
        mark_used(&mut used);
        for &number in &self.kept {
            used[usize::from(number) / 64] |= 1 << (number % 64);
        }
        let is_used =
            |number: usize| number < self.first || used[number / 64] & 1 << (number % 64) != 0;
        for number in self.first..self.names.len() {
            let name = &mut self.names[number];
            // An unused number has no entry, or the one of another number if a script
            // calls a method without a name.
            if !is_used(number) && self.numbers.get(name) == Some(&(number as u16)) {
                self.numbers.remove(name);
                self.text_size -= name.len();
                *name = String::new();
            }
        }
        while self.names.len() > self.first && !is_used(self.names.len() - 1) {
            self.names.pop();
        }
        self.free.clear();
        let numbers = (self.first..self.names.len()).rev();
        let free = numbers.filter(|&number| !is_used(number));
        if self.free.try_reserve_exact(free.clone().count()).is_ok() {
            self.free.extend(free.map(|number| number as u16));
        }
        self.shrink();
        self.set_threshold();
    }

    /// Use less memory after most were freed, if there is some for the copy.
    fn shrink(&mut self) {
        if self.names.len() < self.names.capacity() / 4 {
            let mut names = Vec::new();
            if names.try_reserve_exact(self.names.len()).is_ok() {
                names.append(&mut self.names);
                self.names = names;
            }
        }
        if self.numbers.len() < self.numbers.capacity() / 4 {
            let mut numbers = HashMap::new();
            if numbers.try_reserve(self.numbers.len()).is_ok() {
                numbers.extend(self.numbers.drain());
                self.numbers = numbers;
            }
        }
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

    /// Garbage can be collected while a VM is created.
    #[test]
    fn operators_are_never_freed() {
        let mut symbols = Symbols::new();
        let unused = symbols.intern("unused()");
        symbols.sweep(|_| ());
        assert_eq!(symbols.intern("other()"), unused);
        for name in OPERATORS {
            assert_eq!(symbols.intern(name), operator(name));
        }
    }

    #[test]
    fn unused_ones_are_freed() {
        let mut symbols = Symbols::new();
        symbols.keep_all();
        let size = symbols.size();
        let mut numbers: Vec<_> = (0..MAX - OPERATORS.len())
            .map(|i| symbols.intern(&std::format!("method{i}()")))
            .collect();
        assert_eq!(symbols.try_intern("other()"), None);
        assert!(symbols.should_sweep());
        symbols.keep(numbers[5]);
        let used = numbers[70];
        let mark = |bits: &mut [u64]| bits[usize::from(used) / 64] |= 1 << (used % 64);
        symbols.sweep(mark);
        assert_eq!(symbols.name(numbers[5]), "method5()");
        assert_eq!(symbols.intern("method70()"), used);
        assert_eq!(symbols.len(), usize::from(used) + 1);
        assert!(symbols.size() < size + 10_000, "{}", symbols.size());
        assert!(!symbols.should_sweep());
        // The numbers are used again, each for one name.
        numbers = (0..1000)
            .map(|i| symbols.intern(&std::format!("again{i}()")))
            .collect();
        numbers.extend([used, symbols.intern("method5()")]);
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), 1002);
        assert_eq!(symbols.len(), OPERATORS.len() + 1002);
        for operator in OPERATORS {
            assert_eq!(symbols.intern(operator), super::operator(operator));
        }
    }
}
