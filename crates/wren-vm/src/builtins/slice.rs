//! The part of a list or string that a range selects.

use crate::heap::Range;
use crate::value::{Id, Value};
use crate::vm::{Raised, Vm};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slice {
    pub(crate) start: usize,
    pub(crate) count: usize,
    pub(crate) backwards: bool,
}

impl Slice {
    const fn empty(start: usize) -> Self {
        Self {
            start,
            count: 0,
            backwards: false,
        }
    }

    /// The selected indices of a sequence with `len` items.
    pub(crate) fn new(vm: &mut Vm, range: Id<Range>, len: usize) -> Result<Self, Raised> {
        let &Range {
            from,
            to,
            inclusive,
        } = vm.heap.range(range);
        let count = len as f64;

        // An empty range is allowed at the end, so that `list[0..-1]` and
        // `list[0...list.count]` also copy an empty list.
        if from == count && to == if inclusive { -1.0 } else { count } {
            return Ok(Self::empty(0));
        }

        let start = vm.expect_index(Value::number(from), len, "Range start")?;
        let mut end = vm.expect_integer(Value::number(to), "Range end")?;
        if end < 0.0 {
            end += count;
        }
        if !inclusive {
            if end == start as f64 {
                return Ok(Self::empty(start));
            }
            // From here on, the end is inclusive.
            end += if end >= start as f64 { -1.0 } else { 1.0 };
        }
        if end < 0.0 || end >= count {
            return vm.raise("Range end out of bounds.");
        }

        let end = end as usize;
        Ok(Self {
            start,
            count: start.abs_diff(end) + 1,
            backwards: end < start,
        })
    }

    pub(crate) fn indices(self) -> impl Iterator<Item = usize> {
        (0..self.count).map(move |offset| {
            if self.backwards {
                self.start - offset
            } else {
                self.start + offset
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec::Vec;

    use super::*;
    use crate::vm::Config;

    fn select(from: f64, to: f64, inclusive: bool, len: usize) -> Result<Vec<usize>, String> {
        let mut vm = Vm::bare(Config::default());
        let range = vm.heap.new_range(Range {
            from,
            to,
            inclusive,
        });
        match Slice::new(&mut vm, range, len) {
            Ok(slice) => Ok(slice.indices().collect()),
            Err(Raised) => Err(vm.error_text()),
        }
    }

    #[test]
    fn inclusive_ranges() {
        let select = |from, to| select(from, to, true, 3);
        assert_eq!(select(0.0, -1.0), Ok([0, 1, 2].into()));
        assert_eq!(select(2.0, 0.0), Ok([2, 1, 0].into()));
        assert_eq!(select(-1.0, 0.0), Ok([2, 1, 0].into()));
        assert_eq!(select(1.0, 1.0), Ok([1].into()));
        assert_eq!(select(3.0, -1.0), Ok([].into()));
        for (from, to) in [(3.0, 3.0), (-4.0, 1.0), (f64::INFINITY, 1.0)] {
            assert_eq!(select(from, to), Err("Range start out of bounds.".into()));
        }
        for to in [3.0, -4.0, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(select(0.0, to), Err("Range end out of bounds.".into()));
        }
        assert_eq!(
            select(0.5, 1.5),
            Err("Range start must be an integer.".into())
        );
        for to in [1.5, f64::NAN] {
            assert_eq!(select(1.0, to), Err("Range end must be an integer.".into()));
        }
    }

    #[test]
    fn exclusive_ranges() {
        let select = |from, to| select(from, to, false, 3);
        assert_eq!(select(0.0, 3.0), Ok([0, 1, 2].into()));
        assert_eq!(select(0.0, -1.0), Ok([0, 1].into()));
        assert_eq!(select(2.0, 0.0), Ok([2, 1].into()));
        assert_eq!(select(2.0, 3.0), Ok([2].into()));
        assert_eq!(select(2.0, -4.0), Ok([2, 1, 0].into()));
        assert_eq!(select(0.0, -4.0), Ok([0].into()));
        for (from, to) in [(0.0, 0.0), (1.0, 1.0), (-1.0, -1.0), (3.0, 3.0)] {
            assert_eq!(select(from, to), Ok([].into()));
        }
        for (from, to) in [(3.0, 5.0), (3.0, 0.0)] {
            assert_eq!(select(from, to), Err("Range start out of bounds.".into()));
        }
        for to in [4.0, -5.0] {
            assert_eq!(select(0.0, to), Err("Range end out of bounds.".into()));
        }
    }

    #[test]
    fn ranges_of_an_empty_sequence() {
        assert_eq!(select(0.0, -1.0, true, 0), Ok([].into()));
        assert_eq!(select(0.0, 0.0, false, 0), Ok([].into()));
        for (from, to, inclusive) in [(0.0, 0.0, true), (-1.0, 0.0, true), (0.0, -1.0, false)] {
            assert_eq!(
                select(from, to, inclusive, 0),
                Err("Range start out of bounds.".into())
            );
        }
    }
}
