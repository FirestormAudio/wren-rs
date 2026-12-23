//! Methods of `Map`.
//!
//! Scripts can see the order of the entries, so the hash table works exactly like
//! that of upstream: open addressing with linear probing, where removed entries
//! leave a mark behind.

use alloc::vec::Vec;

use crate::builtins::receiver;
use crate::heap::{hash_bytes, Class, Entry, Map, Range, Str};
use crate::value::{Id, Kind, Value};
use crate::vm::{Raised, Vm};

pub(crate) fn install(vm: &mut Vm) {
    let class = vm.core.map;
    vm.static_primitive(class, "new()", new);
    vm.primitive(class, "[_]", subscript);
    vm.primitive(class, "[_]=(_)", set_subscript);
    vm.primitive(class, "addCore_(_,_)", add_core);
    vm.primitive(class, "clear()", clear);
    vm.primitive(class, "containsKey(_)", contains_key);
    vm.primitive(class, "count", count);
    vm.primitive(class, "remove(_)", remove);
    vm.primitive(class, "iterate(_)", iterate);
    vm.primitive(class, "keyIteratorValue_(_)", |vm, this, iterator, _| {
        Ok(entry(vm, this, iterator)?.key)
    });
    vm.primitive(class, "valueIteratorValue_(_)", |vm, this, iterator, _| {
        Ok(entry(vm, this, iterator)?.value)
    });
}

/// An entry that was never used.
const EMPTY: Entry = Entry {
    key: Value::UNDEFINED,
    value: Value::FALSE,
};
/// An entry whose key was removed. Keys after it may have been added when it was
/// still there.
const REMOVED: Entry = Entry {
    key: Value::UNDEFINED,
    value: Value::TRUE,
};
const MIN_CAPACITY: usize = 16;

/// How many keys fit before the map grows.
fn max_count(capacity: usize) -> usize {
    capacity / 4 * 3
}

/// Count the work of going through so many entries.
fn spend_entries(vm: &Vm, count: usize) {
    vm.spend_work(count * size_of::<Entry>());
}

/// The index of the entry with a key, or else of the one to put it in.
#[inline(always)]
fn probe(
    vm: &Vm,
    entries: &[Entry],
    hash: u32,
    is_key: impl Fn(Value) -> bool,
) -> Result<usize, usize> {
    let mask = entries.len().wrapping_sub(1);
    let mut index = hash as usize & mask;
    let mut removed = None;
    for probed in 0..entries.len() {
        let entry = entries[index];
        if is_key(entry.key) {
            spend_entries(vm, probed);
            return Ok(index);
        }
        if entry.key == Value::UNDEFINED {
            if entry == EMPTY {
                spend_entries(vm, probed);
                return Err(removed.unwrap_or(index));
            }
            removed = removed.or(Some(index));
        }
        index = (index + 1) & mask;
    }
    spend_entries(vm, entries.len());
    Err(removed.unwrap_or_default())
}

fn hash_bits(bits: u64) -> u32 {
    let mut hash = (!bits).wrapping_add(bits << 18);
    hash ^= hash >> 31;
    hash = hash.wrapping_mul(21);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 6);
    hash ^= hash >> 22;
    hash as u32 & 0x3fff_ffff
}

/// `None` if the value can't be a key.
#[inline(always)]
fn hash(vm: &Vm, key: Value) -> Option<u32> {
    if !key.is_object() {
        Some(hash_bits(key.to_bits()))
    } else if let Some(string) = key.as_object::<Str>() {
        Some(vm.heap.str(string).hash())
    } else if let Some(range) = key.as_object::<Range>() {
        let range = vm.heap.range(range);
        Some(hash_bits(range.from.to_bits()) ^ hash_bits(range.to.to_bits()))
    } else if let Some(class) = key.as_object::<Class>() {
        let name = vm.heap.class(class).name.as_object::<Str>()?;
        Some(vm.heap.str(name).hash())
    } else {
        None
    }
}

/// What [`probe`] returns for this map and key.
#[inline(always)]
fn find(vm: &mut Vm, map: Id<Map>, key: Value) -> Result<Result<usize, usize>, Raised> {
    if let Some(string) = key.as_object::<Str>() {
        return Ok(find_string(vm, map, string));
    }
    if key.is_object() {
        return find_object(vm, map, key);
    }
    let entries = &vm.heap.map(map).entries;
    Ok(probe(vm, entries, hash_bits(key.to_bits()), |other| {
        other == key
    }))
}

#[inline(never)]
fn find_string(vm: &Vm, map: Id<Map>, key: Id<Str>) -> Result<usize, usize> {
    let string = vm.heap.str(key);
    vm.spend_work(string.bytes.len());
    let hash = string.hash();
    let is_key = |other: Value| {
        other.as_object::<Str>().is_some_and(|other| {
            other == key || {
                let other = vm.heap.str(other);
                other.hash() == hash && {
                    vm.spend_work(string.bytes.len());
                    other.bytes == string.bytes
                }
            }
        })
    };
    probe(vm, &vm.heap.map(map).entries, hash, is_key)
}

/// The value of a key that is a string with these bytes.
pub(crate) fn get_string(vm: &Vm, map: Id<Map>, key: &[u8]) -> Option<Value> {
    let entries = &vm.heap.map(map).entries;
    let is_key = |other| vm.bytes(other) == Some(key);
    let index = probe(vm, entries, hash_bytes(key), is_key).ok()?;
    Some(entries[index].value)
}

#[inline(never)]
fn find_object(vm: &mut Vm, map: Id<Map>, key: Value) -> Result<Result<usize, usize>, Raised> {
    let Some(hash) = hash(vm, key) else {
        return vm.raise("Key must be a value type.");
    };
    let entries = &vm.heap.map(map).entries;
    Ok(probe(vm, entries, hash, |other| vm.same(other, key)))
}

fn new(vm: &mut Vm, _: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(vm.heap.try_new_map(Map::default())?.into())
}

fn subscript(vm: &mut Vm, this: Value, key: Value, _: Value) -> Result<Value, Raised> {
    get(vm, receiver(this), key)
}

/// The value of a key, or `null`.
pub(crate) fn get(vm: &mut Vm, map: Id<Map>, key: Value) -> Result<Value, Raised> {
    let found = find(vm, map, key)?;
    Ok(found.map_or(Value::NULL, |index| vm.heap.map(map).entries[index].value))
}

fn contains_key(vm: &mut Vm, this: Value, key: Value, _: Value) -> Result<Value, Raised> {
    let found = find(vm, receiver(this), key)?;
    Ok(Value::bool(found.is_ok()))
}

fn set_subscript(vm: &mut Vm, this: Value, key: Value, value: Value) -> Result<Value, Raised> {
    insert(vm, receiver(this), key, value)?;
    Ok(value)
}

/// Adds an entry of a map literal.
fn add_core(vm: &mut Vm, this: Value, key: Value, value: Value) -> Result<Value, Raised> {
    insert(vm, receiver(this), key, value)?;
    Ok(this)
}

/// Set the value of a key.
pub(crate) fn insert(vm: &mut Vm, id: Id<Map>, key: Value, value: Value) -> Result<(), Raised> {
    let mut found = find(vm, id, key)?;
    let map = vm.heap.map(id);
    // Even if the key is already there.
    if map.count >= max_count(map.entries.len()) {
        let capacity = (map.entries.len() * 2).max(MIN_CAPACITY);
        resize(vm, id, capacity)?;
        found = find(vm, id, key)?;
    }
    let map = vm.heap.map_mut(id);
    match found {
        Ok(index) => map.entries[index].value = value,
        Err(index) => {
            map.entries[index] = Entry { key, value };
            map.count += 1;
        }
    }
    Ok(())
}

/// Move the entries to a new table.
#[cold]
#[inline(never)]
fn resize(vm: &mut Vm, map: Id<Map>, capacity: usize) -> Result<(), Raised> {
    let mut entries: Vec<Entry> = vm.heap.with_capacity(capacity)?;
    entries.resize(capacity, EMPTY);
    spend_entries(vm, capacity);
    for &entry in &vm.heap.map(map).entries {
        let key = entry.key;
        if key == Value::UNDEFINED {
            continue;
        }
        let hash = hash(vm, key).unwrap_or_default();
        // All keys are different, with one exception: ranges from 0 and -0 are
        // equal, but may not have been found because their hashes differ. As in
        // upstream, the count is wrong if one replaces the other here.
        let is_range = key.kind() == Some(Kind::Range);
        match probe(vm, &entries, hash, |other| is_range && vm.same(other, key)) {
            Ok(index) => entries[index].value = entry.value,
            Err(index) => entries[index] = entry,
        }
    }
    replace_entries(vm, map, entries);
    Ok(())
}

fn replace_entries(vm: &mut Vm, map: Id<Map>, entries: Vec<Entry>) {
    let after = size_of_val(&*entries);
    let before = core::mem::replace(&mut vm.heap.map_mut(map).entries, entries);
    vm.heap.resized(size_of_val(&*before), after);
}

fn remove(vm: &mut Vm, this: Value, key: Value, _: Value) -> Result<Value, Raised> {
    let id = receiver(this);
    let Ok(index) = find(vm, id, key)? else {
        return Ok(Value::NULL);
    };
    let map = vm.heap.map_mut(id);
    let value = core::mem::replace(&mut map.entries[index], REMOVED).value;
    map.count -= 1;
    let smaller = map.entries.len() / 2;
    if map.count == 0 {
        replace_entries(vm, id, Vec::new());
    } else if smaller >= MIN_CAPACITY && map.count < max_count(smaller) {
        // Without memory for the smaller table, the map keeps the one it has.
        if resize(vm, id, smaller).is_err() {
            vm.heap.take_shortage();
        }
    }
    Ok(value)
}

fn clear(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    let map = receiver(this);
    vm.heap.map_mut(map).count = 0;
    replace_entries(vm, map, Vec::new());
    Ok(Value::NULL)
}

fn count(vm: &mut Vm, this: Value, _: Value, _: Value) -> Result<Value, Raised> {
    Ok(Value::number(vm.heap.map(receiver(this)).count as f64))
}

/// Iterators are the indices of entries.
fn iterate(vm: &mut Vm, this: Value, iterator: Value, _: Value) -> Result<Value, Raised> {
    let map = receiver(this);
    if vm.heap.map(map).count == 0 {
        return Ok(Value::FALSE);
    }
    let start = if iterator == Value::NULL {
        0
    } else if let Some(index) = iterator.as_index() {
        index + 1
    } else {
        // Whole numbers that aren't an index are out of bounds.
        vm.expect_integer(iterator, "Iterator")?;
        return Ok(Value::FALSE);
    };
    let entries = vm.heap.map(map).entries.iter().enumerate();
    let mut used = entries
        .skip(start)
        .filter(|(_, entry)| entry.key != Value::UNDEFINED);
    let next = used.next();
    spend_entries(vm, next.map_or(0, |(index, _)| index - start));
    Ok(next.map_or(Value::FALSE, |(index, _)| Value::number(index as f64)))
}

fn entry(vm: &mut Vm, this: Value, iterator: Value) -> Result<Entry, Raised> {
    let map = receiver(this);
    let index = vm.expect_index(iterator, vm.heap.map(map).entries.len(), "Iterator")?;
    let entry = vm.heap.map(map).entries[index];
    if entry.key == Value::UNDEFINED {
        return vm.raise("Invalid map iterator.");
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    use crate::builtins::call;
    use crate::heap::{Entry, Foreign, List, Range};
    use crate::value::Value;
    use crate::vm::{Config, Vm};

    fn n(number: f64) -> Value {
        Value::number(number)
    }

    fn new(vm: &mut Vm) -> Value {
        let class = vm.core.map.into();
        call(vm, class, "new()", &[]).unwrap()
    }

    fn set(vm: &mut Vm, map: Value, key: Value, value: Value) {
        assert_eq!(call(vm, map, "[_]=(_)", &[key, value]), Ok(value));
    }

    /// A map with keys from 0, each with ten times that as value.
    fn with_count(vm: &mut Vm, count: u32) -> Value {
        let map = new(vm);
        for key in 0..count {
            let key = f64::from(key);
            set(vm, map, n(key), n(key * 10.0));
        }
        map
    }

    fn count(vm: &mut Vm, map: Value) -> f64 {
        let count = call(vm, map, "count", &[]).unwrap();
        count.as_number().unwrap()
    }

    fn capacity(vm: &Vm, map: Value) -> usize {
        vm.heap.map(map.as_object().unwrap()).entries.len()
    }

    #[test]
    fn values_are_found_by_key() {
        let mut vm = Vm::bare(Config::default());
        let map = new(&mut vm);
        let mut range = |to| {
            Value::from(vm.heap.new_range(Range {
                from: 1.0,
                to,
                inclusive: true,
            }))
        };
        let ranges = [range(2.0), range(2.0), range(3.0)];
        let texts = ["text", "text", "test"].map(|text| vm.string(text));
        let classes = [vm.core.num, vm.core.num, vm.core.string].map(Value::from);
        // Each has the key, one that is the same, and one that isn't.
        let keys = [
            ranges,
            texts,
            classes,
            [n(0.0), n(0.0), n(-0.0)],
            [n(f64::NAN), n(f64::NAN), n(1.0)],
            [n(1e300), n(1e300), n(0.1)],
            [Value::NULL, Value::NULL, n(2.0)],
            [Value::TRUE, Value::TRUE, Value::FALSE],
        ];
        for (number, [key, ..]) in keys.into_iter().enumerate() {
            set(&mut vm, map, key, n(number as f64));
        }
        assert_eq!(count(&mut vm, map), 8.0);
        for (number, [_, same, other]) in keys.into_iter().enumerate() {
            let number = n(number as f64);
            assert_eq!(call(&mut vm, map, "[_]", &[same]), Ok(number));
            assert_eq!(call(&mut vm, map, "[_]", &[other]), Ok(Value::NULL));
            for (key, found) in [(same, Value::TRUE), (other, Value::FALSE)] {
                assert_eq!(call(&mut vm, map, "containsKey(_)", &[key]), Ok(found));
            }
            assert_eq!(call(&mut vm, map, "remove(_)", &[other]), Ok(Value::NULL));
            assert_eq!(call(&mut vm, map, "remove(_)", &[same]), Ok(number));
            assert_eq!(call(&mut vm, map, "remove(_)", &[same]), Ok(Value::NULL));
        }
        assert_eq!(count(&mut vm, map), 0.0);
    }

    #[test]
    fn a_key_with_the_value_null_is_in_the_map() {
        let mut vm = Vm::bare(Config::default());
        let map = new(&mut vm);
        set(&mut vm, map, n(1.0), Value::NULL);
        let found = call(&mut vm, map, "containsKey(_)", &[n(1.0)]);
        assert_eq!(found, Ok(Value::TRUE));
        assert_eq!(count(&mut vm, map), 1.0);
    }

    #[test]
    fn setting_a_key_again_replaces_its_value() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 3);
        set(&mut vm, map, n(1.0), n(5.0));
        assert_eq!(count(&mut vm, map), 3.0);
        assert_eq!(call(&mut vm, map, "[_]", &[n(1.0)]), Ok(n(5.0)));
    }

    #[test]
    fn objects_that_can_change_are_no_keys() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 1);
        let list = vm.heap.new_list(List::default()).into();
        let instance = vm.heap.new_instance(vm.core.object, 0).into();
        let foreign = vm.heap.new_foreign(Foreign::default()).into();
        for key in [list, instance, map, foreign] {
            for signature in [
                "[_]",
                "[_]=(_)",
                "addCore_(_,_)",
                "containsKey(_)",
                "remove(_)",
            ] {
                let result = call(&mut vm, map, signature, &[key, Value::NULL]);
                assert_eq!(result, Err("Key must be a value type.".into()));
            }
        }
        assert_eq!(count(&mut vm, map), 1.0);
    }

    #[test]
    fn literals_and_clearing() {
        let mut vm = Vm::bare(Config::default());
        let map = new(&mut vm);
        let added = call(&mut vm, map, "addCore_(_,_)", &[n(1.0), n(2.0)]);
        assert_eq!(added, Ok(map));
        assert_eq!(call(&mut vm, map, "[_]", &[n(1.0)]), Ok(n(2.0)));
        for _ in 0..2 {
            assert_eq!(call(&mut vm, map, "clear()", &[]), Ok(Value::NULL));
            assert_eq!(count(&mut vm, map), 0.0);
            assert_eq!(call(&mut vm, map, "[_]", &[n(1.0)]), Ok(Value::NULL));
        }
    }

    #[test]
    fn iteration_visits_all_keys() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 100);
        let mut keys = Vec::new();
        let mut iterator = Value::NULL;
        loop {
            iterator = call(&mut vm, map, "iterate(_)", &[iterator]).unwrap();
            if iterator == Value::FALSE {
                break;
            }
            let key = call(&mut vm, map, "keyIteratorValue_(_)", &[iterator]);
            let value = call(&mut vm, map, "valueIteratorValue_(_)", &[iterator]);
            let key = key.unwrap().as_number().unwrap();
            assert_eq!(value, Ok(n(key * 10.0)));
            keys.push(key as u32);
        }
        keys.sort_unstable();
        assert!(keys.into_iter().eq(0..100));
    }

    #[test]
    fn iterators_are_checked() {
        let mut vm = Vm::bare(Config::default());
        let empty = new(&mut vm);
        // An empty map does not look at the iterator.
        for iterator in [Value::NULL, Value::TRUE, n(0.5)] {
            let result = call(&mut vm, empty, "iterate(_)", &[iterator]);
            assert_eq!(result, Ok(Value::FALSE));
        }
        let map = with_count(&mut vm, 1);
        for end in [15.0, 16.0, -1.0, 1e300, f64::INFINITY] {
            let result = call(&mut vm, map, "iterate(_)", &[n(end)]);
            assert_eq!(result, Ok(Value::FALSE));
        }
        for (iterator, problem) in [
            (Value::TRUE, "must be a number."),
            (n(0.5), "must be an integer."),
            (n(f64::NAN), "must be an integer."),
        ] {
            for signature in [
                "iterate(_)",
                "keyIteratorValue_(_)",
                "valueIteratorValue_(_)",
            ] {
                let result = call(&mut vm, map, signature, &[iterator]);
                assert_eq!(result, Err(format!("Iterator {problem}")));
            }
        }

        let first = call(&mut vm, map, "iterate(_)", &[Value::NULL]).unwrap();
        let first = first.as_number().unwrap();
        for signature in ["keyIteratorValue_(_)", "valueIteratorValue_(_)"] {
            let mut value = |iterator| call(&mut vm, map, signature, &[n(iterator)]);
            // Negative ones count from the end.
            assert_eq!(value(first - 16.0), value(first));
            for iterator in [16.0, -17.0] {
                assert_eq!(value(iterator), Err("Iterator out of bounds.".into()));
            }
            let other = (first + 1.0) % 16.0;
            assert_eq!(value(other), Err("Invalid map iterator.".into()));
        }
    }

    #[test]
    fn maps_grow_and_shrink() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 12);
        assert_eq!(capacity(&vm, map), 16);
        // Room for one more is made even if the key is already there.
        set(&mut vm, map, n(0.0), n(0.0));
        assert_eq!(capacity(&vm, map), 32);
        let remove = |vm: &mut Vm, key| call(vm, map, "remove(_)", &[n(key)]).unwrap();
        remove(&mut vm, 0.0);
        assert_eq!(capacity(&vm, map), 16);
        for key in 1..11 {
            remove(&mut vm, f64::from(key));
        }
        assert_eq!(capacity(&vm, map), 16);
        remove(&mut vm, 11.0);
        assert_eq!(capacity(&vm, map), 0);
    }

    #[test]
    fn a_table_without_free_entries_still_works() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 1);
        // Leaves a trace of a removed key in every entry.
        for key in 1..1000 {
            set(&mut vm, map, n(f64::from(key)), Value::NULL);
            call(&mut vm, map, "remove(_)", &[n(f64::from(key))]).unwrap();
        }
        let entries = &vm.heap.map(map.as_object().unwrap()).entries;
        let empty = Entry {
            key: Value::UNDEFINED,
            value: Value::FALSE,
        };
        assert!(entries.len() == 16 && !entries.contains(&empty));
        let mut contains = |key| call(&mut vm, map, "containsKey(_)", &[n(key)]);
        assert_eq!(contains(1.0), Ok(Value::FALSE));
        assert_eq!(contains(0.0), Ok(Value::TRUE));
        set(&mut vm, map, n(1.0), n(2.0));
        assert_eq!(call(&mut vm, map, "[_]", &[n(1.0)]), Ok(n(2.0)));
        assert_eq!(count(&mut vm, map), 2.0);
    }

    #[test]
    fn memory_is_accounted_for() {
        let mut vm = Vm::bare(Config::default());
        let map = new(&mut vm);
        let empty = vm.heap.size();
        for key in 0..1000 {
            set(&mut vm, map, n(f64::from(key)), n(0.0));
            assert_eq!(vm.heap.size() - empty, capacity(&vm, map) * 16);
        }
        assert_eq!(capacity(&vm, map), 2048);
        for key in 0..990 {
            call(&mut vm, map, "remove(_)", &[n(f64::from(key))]).unwrap();
            assert_eq!(vm.heap.size() - empty, capacity(&vm, map) * 16);
        }
        assert_eq!(capacity(&vm, map), 16);
        call(&mut vm, map, "clear()", &[]).unwrap();
        assert_eq!(vm.heap.size(), empty);
    }

    #[test]
    fn huge_maps_are_an_error() {
        let mut vm = Vm::bare(Config::default());
        let map = with_count(&mut vm, 24);
        vm.heap.set_max(vm.heap.memory() + 1000);
        let out_of_memory: Result<Value, String> = Err("Out of memory.".into());
        for signature in ["[_]=(_)", "addCore_(_,_)"] {
            let result = call(&mut vm, map, signature, &[n(24.0), n(0.0)]);
            assert_eq!(result, out_of_memory);
        }
        assert_eq!(count(&mut vm, map), 24.0);
        assert_eq!(call(&mut vm, map, "[_]", &[n(23.0)]), Ok(n(230.0)));
    }
}
