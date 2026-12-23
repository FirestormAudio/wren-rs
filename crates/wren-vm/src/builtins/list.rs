//! Methods of `List`.

use alloc::vec::Vec;

use crate::builtins::slice::Slice;
use crate::builtins::{out_of_memory, receiver, with_capacity};
use crate::heap::{List, Range};
use crate::value::{Id, Value};
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.list;
    vm.static_primitive(class, "filled(_,_)", filled);
    vm.static_primitive(class, "new()", new);
    vm.primitive(class, "[_]", subscript);
    vm.primitive(class, "[_]=(_)", set_subscript);
    vm.primitive(class, "add(_)", add);
    vm.primitive(class, "addCore_(_)", add_core);
    vm.primitive(class, "clear()", clear);
    vm.primitive(class, "count", count);
    vm.primitive(class, "insert(_,_)", insert);
    vm.primitive(class, "iterate(_)", iterate);
    vm.primitive(class, "iteratorValue(_)", iterator_value);
    vm.primitive(class, "removeAt(_)", remove_at);
    vm.primitive(class, "remove(_)", remove);
    vm.primitive(class, "indexOf(_)", index_of);
    vm.primitive(class, "swap(_,_)", swap);
}

fn filled(vm: &mut Vm, _: Value, size: Value, value: Value) -> Result<Value, Raised> {
    let size = vm.expect_integer(size, "Size")?;
    if size < 0.0 {
        return vm.raise("Size cannot be negative.");
    }
    let size = size as usize;
    let mut items = with_capacity(vm, size)?;
    items.resize(size, value);
    vm.spend_work(size);
    Ok(vm.heap.new_list(List { items }).into())
}

fn new(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(vm.heap.new_list(List::default()).into())
}

fn subscript(vm: &mut Vm, this: Value, index: Value, _: Value) -> Result<Value, Raised> {
    let items = &vm.heap.list(receiver(this)).items;
    match index.as_index().and_then(|index| items.get(index)) {
        Some(&item) => Ok(item),
        None => subscript_slowly(vm, receiver(this), index),
    }
}

/// Handles negative indices, ranges and errors.
#[cold]
fn subscript_slowly(vm: &mut Vm, list: Id<List>, index: Value) -> Result<Value, Raised> {
    if index.is_number() {
        return item(vm, list, index, "Subscript");
    }
    let Some(range) = index.as_object::<Range>() else {
        return vm.raise("Subscript must be a number or a range.");
    };
    let slice = Slice::new(vm, range, vm.heap.list(list).items.len())?;
    vm.spend_work(slice.count);
    let mut items = with_capacity(vm, slice.count)?;
    let source = &vm.heap.list(list).items;
    items.extend(slice.indices().map(|index| source[index]));
    Ok(vm.heap.new_list(List { items }).into())
}

#[cold]
fn item(vm: &mut Vm, list: Id<List>, index: Value, what: &str) -> Result<Value, Raised> {
    let index = vm.expect_index(index, vm.heap.list(list).items.len(), what)?;
    Ok(vm.heap.list(list).items[index])
}

fn set_subscript(vm: &mut Vm, this: Value, index: Value, value: Value) -> Result<Value, Raised> {
    let items = &mut vm.heap.list_mut(receiver(this)).items;
    match index.as_index().and_then(|index| items.get_mut(index)) {
        Some(item) => *item = value,
        None => set_subscript_slowly(vm, receiver(this), index, value)?,
    }
    Ok(value)
}

/// Handles negative indices and errors.
#[cold]
fn set_subscript_slowly(
    vm: &mut Vm,
    list: Id<List>,
    index: Value,
    value: Value,
) -> Result<(), Raised> {
    let index = vm.expect_index(index, vm.heap.list(list).items.len(), "Subscript")?;
    vm.heap.list_mut(list).items[index] = value;
    Ok(())
}

fn add(vm: &mut Vm, this: Value, value: Value, _: Value) -> Result<Value, Raised> {
    push(vm, receiver(this), value)?;
    Ok(value)
}

/// Adds an item of a list literal.
fn add_core(vm: &mut Vm, this: Value, value: Value, _: Value) -> Result<Value, Raised> {
    push(vm, receiver(this), value)?;
    Ok(this)
}

#[inline(always)]
fn push(vm: &mut Vm, list: Id<List>, value: Value) -> Result<(), Raised> {
    let items = &mut vm.heap.list_mut(list).items;
    if items.len() < items.capacity() {
        items.push(value);
        return Ok(());
    }
    grow(vm, list)?;
    vm.heap.push(list, value);
    Ok(())
}

/// Make room for more items in a full list.
#[cold]
fn grow(vm: &mut Vm, list: Id<List>) -> Result<(), Raised> {
    let max = vm.config.max_heap_size;
    let items = &mut vm.heap.list_mut(list).items;
    let before = size(items);
    let additional = items.len().max(4);
    if before.saturating_add(additional * size_of::<Value>()) > max
        || items.try_reserve_exact(additional).is_err()
    {
        return out_of_memory(vm);
    }
    let after = size(items);
    vm.heap.resized(before, after);
    Ok(())
}

/// The memory that items use, in bytes.
fn size(items: &Vec<Value>) -> usize {
    items.capacity() * size_of::<Value>()
}

fn clear(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let items = core::mem::take(&mut vm.heap.list_mut(receiver(this)).items);
    vm.heap.resized(size(&items), 0);
    Ok(Value::NULL)
}

fn count(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(number(vm.heap.list(receiver(this)).items.len()))
}

fn number(index: usize) -> Value {
    Value::number(index as f64)
}

fn insert(vm: &mut Vm, this: Value, index: Value, value: Value) -> Result<Value, Raised> {
    let list = receiver(this);
    let len = vm.heap.list(list).items.len();
    // Inserting after the last item is fine.
    let index = vm.expect_index(index, len + 1, "Index")?;
    if len == vm.heap.list(list).items.capacity() {
        grow(vm, list)?;
    }
    vm.spend_work(len - index);
    vm.heap.list_mut(list).items.insert(index, value);
    Ok(value)
}

fn iterate(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let count = vm.heap.list(receiver(this)).items.len();
    if let Some(index) = iterator.as_index() {
        return Ok(if index < count.saturating_sub(1) {
            number(index + 1)
        } else {
            Value::FALSE
        });
    }
    start_iterating(vm, count, iterator)
}

#[inline(never)]
fn start_iterating(vm: &mut Vm, count: usize, iterator: Value) -> Result<Value, Raised> {
    if iterator != Value::NULL {
        // Whole numbers that aren't an index are out of bounds.
        vm.expect_integer(iterator, "Iterator")?;
        return Ok(Value::FALSE);
    }
    Ok(if count == 0 { Value::FALSE } else { number(0) })
}

fn iterator_value(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let items = &vm.heap.list(receiver(this)).items;
    match iterator.as_index().and_then(|index| items.get(index)) {
        Some(&item) => Ok(item),
        None => item(vm, receiver(this), iterator, "Iterator"),
    }
}

fn remove_at(vm: &mut Vm, this: Value, index: Value, _: Value) -> Result<Value, Raised> {
    let list = receiver(this);
    let index = vm.expect_index(index, vm.heap.list(list).items.len(), "Index")?;
    Ok(take(vm, list, index))
}

fn remove(vm: &mut Vm, this: Value, value: Value, _: Value) -> Result<Value, Raised> {
    let list = receiver(this);
    Ok(match find(vm, list, value) {
        Some(index) => take(vm, list, index),
        None => Value::NULL,
    })
}

/// Remove an item. Also frees memory if most of it is unused.
fn take(vm: &mut Vm, list: Id<List>, index: usize) -> Value {
    let items = &mut vm.heap.list_mut(list).items;
    let removed = items.remove(index);
    let moved = items.len() - index;
    if items.len() < items.capacity() / 4 {
        let before = size(items);
        items.shrink_to(items.capacity() / 2);
        let after = size(items);
        vm.heap.resized(before, after);
    }
    vm.spend_work(moved);
    removed
}

fn index_of(vm: &mut Vm, this: Value, value: Value, _: Value) -> Result<Value, Raised> {
    let index = find(vm, receiver(this), value);
    Ok(index.map_or(Value::number(-1.0), number))
}

fn find(vm: &Vm, list: Id<List>, value: Value) -> Option<usize> {
    let items = &vm.heap.list(list).items;
    let found = items.iter().position(|&item| vm.same(item, value));
    vm.spend_work(found.unwrap_or(items.len()));
    found
}

fn swap(vm: &mut Vm, this: Value, a: Value, b: Value) -> Result<Value, Raised> {
    let list = receiver(this);
    let len = vm.heap.list(list).items.len();
    let a = vm.expect_index(a, len, "Index 0")?;
    let b = vm.expect_index(b, len, "Index 1")?;
    vm.heap.list_mut(list).items.swap(a, b);
    Ok(Value::NULL)
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;
    use crate::builtins::call;
    use crate::vm::Config;

    fn n(number: f64) -> Value {
        Value::number(number)
    }

    fn list(vm: &mut Vm, items: &[f64]) -> Value {
        let items = items.iter().map(|&item| n(item)).collect();
        vm.heap.new_list(List { items }).into()
    }

    fn items(vm: &Vm, list: Value) -> Vec<f64> {
        let items = &vm.heap.list(list.as_object().unwrap()).items;
        items.iter().map(|item| item.as_number().unwrap()).collect()
    }

    /// Call a method of `[1, 2, 3]`. Returns the result and the list after it.
    fn on_123(signature: &str, args: &[Value]) -> (Result<Value, String>, Vec<f64>) {
        let mut vm = Vm::bare(Config::default());
        let list = list(&mut vm, &[1.0, 2.0, 3.0]);
        let result = call(&mut vm, list, signature, args);
        (result, items(&vm, list))
    }

    #[test]
    fn items_are_read_and_written() {
        for (index, result) in [
            (n(0.0), Ok(n(1.0))),
            (n(-1.0), Ok(n(3.0))),
            (n(-0.0), Ok(n(1.0))),
            (n(3.0), Err("Subscript out of bounds.")),
            (n(-4.0), Err("Subscript out of bounds.")),
            (n(1.5), Err("Subscript must be an integer.")),
            (Value::NULL, Err("Subscript must be a number or a range.")),
        ] {
            assert_eq!(on_123("[_]", &[index]).0, result.map_err(String::from));
        }
        let set = |index| on_123("[_]=(_)", &[index, n(9.0)]);
        assert_eq!(set(n(0.0)), (Ok(n(9.0)), [9.0, 2.0, 3.0].into()));
        assert_eq!(set(n(-1.0)), (Ok(n(9.0)), [1.0, 2.0, 9.0].into()));
        assert_eq!(set(n(3.0)).0, Err("Subscript out of bounds.".into()));
        assert_eq!(
            set(Value::NULL).0,
            Err("Subscript must be a number.".into())
        );
    }

    #[test]
    fn a_range_copies_items() {
        let mut vm = Vm::bare(Config::default());
        let source = list(&mut vm, &[1.0, 2.0, 3.0]);
        for (from, to, result) in [
            (0.0, -1.0, &[1.0, 2.0, 3.0][..]),
            (2.0, 1.0, &[3.0, 2.0]),
            (3.0, -1.0, &[]),
        ] {
            let range = vm.heap.new_range(Range {
                from,
                to,
                inclusive: true,
            });
            let copy = call(&mut vm, source, "[_]", &[range.into()]).unwrap();
            assert_ne!(copy, source);
            assert_eq!(items(&vm, copy), result);
        }
    }

    #[test]
    fn items_are_added() {
        assert_eq!(
            on_123("add(_)", &[n(4.0)]),
            (Ok(n(4.0)), [1.0, 2.0, 3.0, 4.0].into())
        );
        let mut vm = Vm::bare(Config::default());
        let list = list(&mut vm, &[]);
        assert_eq!(call(&mut vm, list, "addCore_(_)", &[n(1.0)]), Ok(list));
        assert_eq!(items(&vm, list), [1.0]);

        let insert = |index| on_123("insert(_,_)", &[n(index), n(9.0)]);
        assert_eq!(insert(0.0), (Ok(n(9.0)), [9.0, 1.0, 2.0, 3.0].into()));
        assert_eq!(insert(3.0), (Ok(n(9.0)), [1.0, 2.0, 3.0, 9.0].into()));
        assert_eq!(insert(-1.0), (Ok(n(9.0)), [1.0, 2.0, 3.0, 9.0].into()));
        assert_eq!(insert(-2.0), (Ok(n(9.0)), [1.0, 2.0, 9.0, 3.0].into()));
        assert_eq!(insert(4.0).0, Err("Index out of bounds.".into()));
    }

    #[test]
    fn items_are_removed() {
        assert_eq!(
            on_123("removeAt(_)", &[n(-3.0)]),
            (Ok(n(1.0)), [2.0, 3.0].into())
        );
        assert_eq!(
            on_123("removeAt(_)", &[n(3.0)]).0,
            Err("Index out of bounds.".into())
        );
        assert_eq!(
            on_123("remove(_)", &[n(2.0)]),
            (Ok(n(2.0)), [1.0, 3.0].into())
        );
        assert_eq!(
            on_123("remove(_)", &[n(4.0)]),
            (Ok(Value::NULL), [1.0, 2.0, 3.0].into())
        );
        assert_eq!(on_123("clear()", &[]), (Ok(Value::NULL), [].into()));
    }

    #[test]
    fn items_are_found_by_their_bits_or_content() {
        let mut vm = Vm::bare(Config::default());
        let numbers = list(&mut vm, &[0.0, f64::NAN, 2.0]);
        for (item, index) in [(0.0, 0.0), (-0.0, -1.0), (f64::NAN, 1.0), (2.0, 2.0)] {
            assert_eq!(
                call(&mut vm, numbers, "indexOf(_)", &[n(item)]),
                Ok(n(index))
            );
        }
        let [a, b] = ["text", "text"].map(|text| vm.string(text));
        call(&mut vm, numbers, "add(_)", &[a]).unwrap();
        assert_eq!(call(&mut vm, numbers, "indexOf(_)", &[b]), Ok(n(3.0)));
        assert_eq!(call(&mut vm, numbers, "remove(_)", &[b]), Ok(a));
    }

    #[test]
    fn items_are_swapped() {
        let swap = |a, b| on_123("swap(_,_)", &[a, b]);
        assert_eq!(
            swap(n(0.0), n(-1.0)),
            (Ok(Value::NULL), [3.0, 2.0, 1.0].into())
        );
        assert_eq!(
            swap(n(3.0), Value::NULL).0,
            Err("Index 0 out of bounds.".into())
        );
        assert_eq!(
            swap(n(0.0), Value::NULL).0,
            Err("Index 1 must be a number.".into())
        );
    }

    #[test]
    fn iteration_visits_all_items() {
        let iterate = |iterator| on_123("iterate(_)", &[iterator]).0;
        assert_eq!(iterate(Value::NULL), Ok(n(0.0)));
        assert_eq!(iterate(n(0.0)), Ok(n(1.0)));
        assert_eq!(iterate(n(1.0)), Ok(n(2.0)));
        for end in [2.0, 3.0, -1.0, 1e300, f64::INFINITY] {
            assert_eq!(iterate(n(end)), Ok(Value::FALSE));
        }
        assert_eq!(iterate(n(0.5)), Err("Iterator must be an integer.".into()));
        assert_eq!(
            iterate(Value::FALSE),
            Err("Iterator must be a number.".into())
        );

        let mut vm = Vm::bare(Config::default());
        let empty = list(&mut vm, &[]);
        for iterator in [Value::NULL, n(0.0)] {
            let result = call(&mut vm, empty, "iterate(_)", &[iterator]);
            assert_eq!(result, Ok(Value::FALSE));
        }

        let value = |iterator| on_123("iteratorValue(_)", &[iterator]).0;
        assert_eq!(value(n(1.0)), Ok(n(2.0)));
        assert_eq!(value(n(-1.0)), Ok(n(3.0)));
        assert_eq!(value(n(3.0)), Err("Iterator out of bounds.".into()));
        assert_eq!(value(Value::NULL), Err("Iterator must be a number.".into()));
    }

    #[test]
    fn lists_are_created() {
        let mut vm = Vm::bare(Config::default());
        let class = vm.core.list.into();
        let empty = call(&mut vm, class, "new()", &[]).unwrap();
        assert_eq!(call(&mut vm, empty, "count", &[]), Ok(n(0.0)));
        let mut filled = |size| {
            let list = call(&mut vm, class, "filled(_,_)", &[size, n(7.0)])?;
            Ok::<_, String>(items(&vm, list))
        };
        assert_eq!(filled(n(2.0)), Ok([7.0, 7.0].into()));
        assert_eq!(filled(n(0.0)), Ok([].into()));
        assert_eq!(filled(n(-1.0)), Err("Size cannot be negative.".into()));
        assert_eq!(filled(n(-0.5)), Err("Size must be an integer.".into()));
        assert_eq!(filled(Value::NULL), Err("Size must be a number.".into()));
    }

    #[test]
    fn memory_is_accounted_for() {
        let mut vm = Vm::bare(Config::default());
        let list = list(&mut vm, &[]);
        let empty = vm.heap.size();
        for index in 0..1000 {
            call(&mut vm, list, "add(_)", &[n(f64::from(index))]).unwrap();
            call(&mut vm, list, "insert(_,_)", &[n(0.0), n(0.0)]).unwrap();
            let items = &vm.heap.list(list.as_object().unwrap()).items;
            assert_eq!(vm.heap.size() - empty, size(items));
        }
        for _ in 0..1990 {
            call(&mut vm, list, "removeAt(_)", &[n(-1.0)]).unwrap();
            let items = &vm.heap.list(list.as_object().unwrap()).items;
            assert_eq!(vm.heap.size() - empty, size(items));
        }
        assert!(vm.heap.size() - empty <= 64 * 8);
        call(&mut vm, list, "clear()", &[]).unwrap();
        assert_eq!(vm.heap.size(), empty);
    }

    #[test]
    fn huge_lists_are_an_error() {
        let out_of_memory = Err("Out of memory.".into());
        // No machine has this much.
        let mut vm = Vm::bare(Config::default());
        let class = vm.core.list.into();
        for size in [1e18, 1e300, f64::INFINITY] {
            let result = call(&mut vm, class, "filled(_,_)", &[n(size), n(0.0)]);
            assert_eq!(result, out_of_memory);
        }

        vm.config.max_heap_size = 1000;
        let result = call(&mut vm, class, "filled(_,_)", &[n(126.0), n(0.0)]);
        assert_eq!(result, out_of_memory);
        let list = call(&mut vm, class, "filled(_,_)", &[n(125.0), n(0.0)]).unwrap();
        for (signature, args) in [
            ("add(_)", &[n(1.0)][..]),
            ("addCore_(_)", &[n(1.0)]),
            ("insert(_,_)", &[n(0.0), n(1.0)]),
        ] {
            assert_eq!(call(&mut vm, list, signature, args), out_of_memory);
        }
        assert_eq!(items(&vm, list).len(), 125);
    }
}
