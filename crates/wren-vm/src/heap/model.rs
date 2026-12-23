//! Compares the heap with a simple model while random programs use it.

use alloc::collections::{BTreeMap, BTreeSet};
use std::vec;

use super::*;
use crate::interpreter::Frame;

/// A deterministic random number generator (xorshift64*).
pub(super) struct Random(pub(super) u64);

impl Random {
    pub(super) fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as usize % bound
    }
}

/// Identifies an object of the model. Never reused.
type Key = usize;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Null,
    True,
    Number(f64),
    Object(Key),
}

/// What an object is expected to contain.
enum Content {
    Instance {
        class: Key,
        fields: Vec<Item>,
    },
    Str(Vec<u8>),
    List(Vec<Item>),
    /// Keys and values.
    Map(Vec<(Item, Item)>),
    Range(f64, f64, bool),
    Closure {
        function: u32,
        upvalues: Vec<Key>,
    },
    Class {
        name: Item,
        attributes: Item,
        superclass: Option<Key>,
        metaclass: Option<Key>,
        /// Closures, except where there is no method.
        methods: Vec<Option<Key>>,
    },
    /// Open if there is a fiber and a slot, and closed otherwise.
    Upvalue(Option<(Key, u32)>, Item),
    Fiber {
        /// The one that runs, and those that wait for it.
        closures: Vec<Key>,
        stack: Vec<Item>,
        upvalues: Vec<Key>,
        caller: Option<Key>,
        error: Item,
    },
}

/// How the heap refers to an object.
#[derive(Clone, Copy)]
enum Reference {
    Value(Value),
    Upvalue(Id<Upvalue>),
}

struct Object {
    reference: Reference,
    content: Content,
}

struct Model {
    heap: Heap,
    random: Random,
    objects: BTreeMap<Key, Object>,
    roots: BTreeSet<Key>,
    next: Key,
}

impl Model {
    fn new(seed: u64) -> Self {
        let mut model = Self {
            heap: Heap::new(Limits {
                max: usize::MAX,
                initial: 1 << 20,
                min: 1 << 10,
                growth: 50,
            }),
            random: Random(seed),
            objects: BTreeMap::new(),
            roots: BTreeSet::new(),
            next: 0,
        };
        model.create_class();
        model
    }

    fn add(&mut self, reference: Reference, content: Content) {
        self.objects
            .insert(self.next, Object { reference, content });
        if self.random.below(4) == 0 {
            self.roots.insert(self.next);
        }
        self.next += 1;
    }

    /// Any object of the kind that `is_kind` accepts, preferring recent ones.
    fn find(&mut self, is_kind: fn(&Content) -> bool) -> Option<Key> {
        let start = self.next - self.random.below(self.next.clamp(1, 500));
        let objects = &self.objects;
        let found = objects.range(..start).rev();
        let found = found.chain(objects.range(start..).rev());
        let mut found = found.filter(|(_, object)| is_kind(&object.content));
        found.next().map(|(&key, _)| key)
    }

    fn item(&mut self) -> Item {
        match self.random.below(6) {
            0 => Item::Null,
            1 => Item::True,
            2 => Item::Number(self.random.below(1000) as f64),
            _ => self
                .find(|content| !matches!(content, Content::Upvalue(..)))
                .map_or(Item::Null, Item::Object),
        }
    }

    fn value(&self, item: Item) -> Value {
        match item {
            Item::Null => Value::NULL,
            Item::True => Value::TRUE,
            Item::Number(number) => Value::number(number),
            Item::Object(key) => match self.objects[&key].reference {
                Reference::Value(value) => value,
                Reference::Upvalue(_) => unreachable!("not a value"),
            },
        }
    }

    fn id<T: crate::value::Object>(&self, key: Key) -> Id<T> {
        self.value(Item::Object(key)).as_object().unwrap()
    }

    fn upvalue(&self, key: Key) -> Id<Upvalue> {
        match self.objects[&key].reference {
            Reference::Upvalue(id) => id,
            Reference::Value(_) => unreachable!("not an upvalue"),
        }
    }

    fn create_class(&mut self) {
        let (name, attributes) = (self.item(), self.item());
        let superclass = self.find(|content| matches!(content, Content::Class { .. }));
        let metaclass = self.find(|content| matches!(content, Content::Class { .. }));
        let id = self.heap.new_class(Class {
            name: self.value(name),
            attributes: self.value(attributes),
            superclass: superclass.map(|key| self.id(key)),
            metaclass: metaclass.map(|key| self.id(key)),
            ..Class::default()
        });
        let content = Content::Class {
            name,
            attributes,
            superclass,
            metaclass,
            methods: Vec::new(),
        };
        self.add(Reference::Value(id.into()), content);
    }

    /// Up to `count` objects of a kind.
    fn find_some(&mut self, count: usize, is_kind: fn(&Content) -> bool) -> Vec<Key> {
        let count = self.random.below(count);
        (0..count).filter_map(|_| self.find(is_kind)).collect()
    }

    fn create_fiber(&mut self) {
        let closures = self.find_some(5, |content| matches!(content, Content::Closure { .. }));
        let upvalues = self.find_some(5, |content| matches!(content, Content::Upvalue(..)));
        let caller = self.find(|content| matches!(content, Content::Fiber { .. }));
        let mut stack: Vec<_> = (0..self.random.below(20)).map(|_| self.item()).collect();
        let error = self.item();
        let frames = closures.iter().map(|&key| Frame {
            closure: self.id(key),
            ip: 0,
            base: 0,
        });
        let mut frames: Vec<_> = frames.collect();
        let state = match frames.pop() {
            Some(frame) if frames.is_empty() && stack.is_empty() => State::New(frame.closure),
            Some(frame) => State::Suspended(frame),
            None => State::Finished,
        };
        if let State::Finished = state {
            stack.clear();
        }
        let id = self.heap.new_fiber(Fiber {
            state,
            caller: caller.map(|key| self.id(key)),
            error: self.value(error),
            top: stack.len(),
            stack: stack.iter().map(|&item| self.value(item)).collect(),
            frames,
            open_upvalues: upvalues.iter().map(|&key| self.upvalue(key)).collect(),
            ..Fiber::default()
        });
        let content = Content::Fiber {
            closures,
            stack,
            upvalues,
            caller,
            error,
        };
        self.add(Reference::Value(id.into()), content);
    }

    fn create(&mut self) {
        match self.random.below(17) {
            0 => self.create_class(),
            1..=2 => {
                let bytes = vec![self.next as u8; self.random.below(100)];
                let value = self.heap.string(&bytes);
                self.add(Reference::Value(value), Content::Str(bytes));
            }
            3 => {
                let (from, to) = (self.next as f64, self.random.below(100) as f64);
                let inclusive = self.random.below(2) == 0;
                let id = self.heap.new_range(Range {
                    from,
                    to,
                    inclusive,
                });
                let content = Content::Range(from, to, inclusive);
                self.add(Reference::Value(id.into()), content);
            }
            4..=5 => {
                let items: Vec<_> = (0..self.random.below(20)).map(|_| self.item()).collect();
                let id = self.heap.new_list(List {
                    items: items.iter().map(|&item| self.value(item)).collect(),
                });
                self.add(Reference::Value(id.into()), Content::List(items));
            }
            6 => {
                let upvalues: Vec<_> = (0..self.random.below(5))
                    .filter_map(|_| self.find(|content| matches!(content, Content::Upvalue(..))))
                    .collect();
                let function = self.next as u32;
                let id = self.heap.new_closure(Closure {
                    function: FunctionId(function),
                    upvalues: upvalues.iter().map(|&key| self.upvalue(key)).collect(),
                });
                let content = Content::Closure { function, upvalues };
                self.add(Reference::Value(id.into()), content);
            }
            7 => {
                let Some(fiber) = self.find(|content| matches!(content, Content::Fiber { .. }))
                else {
                    return self.create_fiber();
                };
                let slot = self.next as u32;
                let id = self.heap.new_upvalue(Upvalue::Open {
                    fiber: self.id(fiber),
                    slot,
                });
                let content = Content::Upvalue(Some((fiber, slot)), Item::Null);
                self.add(Reference::Upvalue(id), content);
            }
            8 => self.create_fiber(),
            9 => {
                let items: Vec<_> = (0..self.random.below(20))
                    .map(|_| (self.item(), self.item()))
                    .collect();
                let entries = items.iter().map(|&(key, value)| Entry {
                    key: self.value(key),
                    value: self.value(value),
                });
                let map = Map {
                    entries: entries.collect(),
                    count: items.len(),
                };
                let id = self.heap.new_map(map);
                self.add(Reference::Value(id.into()), Content::Map(items));
            }
            _ => {
                // Mostly small ones, like in real programs.
                let count = match self.random.below(4) {
                    0 => self.random.below(256),
                    1 => [0, 1, 2, 254, 255][self.random.below(5)],
                    _ => self.random.below(8),
                };
                let Some(class) = self.find(|content| matches!(content, Content::Class { .. }))
                else {
                    return self.create_class();
                };
                let id = self.heap.new_instance(self.id(class), count as u8);
                let fields = vec![Item::Null; count];
                let content = Content::Instance { class, fields };
                self.add(Reference::Value(id.into()), content);
            }
        }
    }

    fn mutate(&mut self) {
        let Some(key) = self.find(|content| !matches!(content, Content::Str(_))) else {
            return;
        };
        let item = self.item();
        let value = self.value(item);
        let choice = self.random.below(1000);
        let closure = self.find(|content| matches!(content, Content::Closure { .. }));
        let method = closure.map_or(Method::None, |key| Method::Block(self.id(key), 0));
        let reference = self.objects[&key].reference;
        let content = &mut self.objects.get_mut(&key).unwrap().content;
        let heap = &mut self.heap;
        match (content, reference) {
            (Content::Instance { fields, .. }, Reference::Value(instance)) => {
                if !fields.is_empty() {
                    let field = choice % fields.len();
                    fields[field] = item;
                    heap.set_field(instance.as_object().unwrap(), field as u8, value);
                }
            }
            (Content::List(items), Reference::Value(list)) => {
                let list = list.as_object().unwrap();
                if choice < 900 {
                    items.push(item);
                    heap.push(list, value).unwrap();
                } else {
                    let items_in_heap = &mut heap.list_mut(list).items;
                    let before = items_in_heap.capacity() * size_of::<Value>();
                    items.truncate(items.len() / 2);
                    items_in_heap.truncate(items.len());
                    items_in_heap.shrink_to_fit();
                    let after = items_in_heap.capacity() * size_of::<Value>();
                    heap.resized(before, after);
                }
            }
            (Content::Map(items), Reference::Value(map)) => {
                let entries = &mut heap.map_mut(map.as_object().unwrap()).entries;
                if let Some(index) = choice.checked_rem(items.len()) {
                    items[index].1 = item;
                    entries[index].value = value;
                }
            }
            (Content::Class { methods, .. }, Reference::Value(class)) => {
                let class = class.as_object().unwrap();
                let symbol = choice % 100;
                if methods.len() <= symbol {
                    methods.resize(symbol + 1, None);
                }
                methods[symbol] = closure;
                let methods_in_heap = &mut heap.class_mut(class).methods;
                let before = methods_in_heap.capacity() * size_of::<Method>();
                methods_in_heap.resize(methods.len(), Method::None);
                methods_in_heap[symbol] = method;
                let after = methods_in_heap.capacity() * size_of::<Method>();
                heap.resized(before, after);
            }
            (Content::Upvalue(slot, content), Reference::Upvalue(id)) => {
                *slot = None;
                *content = item;
                *heap.upvalue_mut(id) = Upvalue::Closed(value);
            }
            _ => (),
        }
    }

    fn reachable(&self) -> BTreeSet<Key> {
        let mut reachable = BTreeSet::new();
        let mut pending: Vec<_> = self.roots.iter().copied().collect();
        while let Some(key) = pending.pop() {
            if !reachable.insert(key) {
                continue;
            }
            let mut add = |item: &Item| {
                if let Item::Object(key) = *item {
                    pending.push(key);
                }
            };
            match &self.objects[&key].content {
                Content::Instance { class, fields } => {
                    fields.iter().for_each(&mut add);
                    pending.push(*class);
                }
                Content::List(items) => items.iter().for_each(add),
                Content::Map(items) => items.iter().for_each(|(key, value)| {
                    add(key);
                    add(value);
                }),
                Content::Closure { upvalues, .. } => pending.extend(upvalues),
                Content::Class {
                    name,
                    attributes,
                    superclass,
                    metaclass,
                    methods,
                } => {
                    [name, attributes].into_iter().for_each(add);
                    pending.extend(methods.iter().chain([superclass, metaclass]).flatten());
                }
                Content::Upvalue(open, item) => {
                    add(item);
                    pending.extend(open.map(|(fiber, _)| fiber));
                }
                Content::Fiber {
                    closures,
                    stack,
                    upvalues,
                    caller,
                    error,
                } => {
                    stack.iter().chain([error]).for_each(add);
                    pending.extend(closures.iter().chain(upvalues).chain(caller));
                }
                Content::Str(_) | Content::Range(..) => (),
            }
        }
        reachable
    }

    fn collect(&mut self) {
        let reachable = self.reachable();
        self.objects.retain(|key, _| reachable.contains(key));
        let (objects, roots) = (&self.objects, &self.roots);
        self.heap.collect(|heap| {
            for key in roots {
                match objects[key].reference {
                    Reference::Value(value) => heap.mark(value),
                    Reference::Upvalue(id) => heap.mark_upvalue(id),
                }
            }
        });
    }

    /// Move objects. This has to follow a collection.
    fn compact(&mut self) {
        let mut program = Program::default();
        let objects = &mut self.objects;
        let before = self.heap.memory;
        let is_smaller = self.heap.compact(&mut program, &mut [], |moves| {
            for object in objects.values_mut() {
                match &mut object.reference {
                    Reference::Value(value) => moves.value(value),
                    Reference::Upvalue(id) => moves.upvalue(id),
                }
            }
        });
        assert_eq!(is_smaller, self.heap.memory < before);
    }

    /// Compare the contents of all objects, and the size of the heap.
    fn check(&self) {
        let heap = &self.heap;
        let mut size = 0;
        for (&key, object) in &self.objects {
            match &object.content {
                Content::Instance { class, fields } => {
                    let id = self.id(key);
                    assert_eq!(heap.instance_class(id), self.id(*class));
                    for (field, &item) in fields.iter().enumerate() {
                        assert_eq!(heap.field(id, field as u8), self.value(item));
                    }
                    size += (fields.len() + 1) * 8;
                }
                Content::Str(bytes) => {
                    assert_eq!(*heap.str(self.id(key)).bytes, **bytes);
                    size += size_of::<Str>() + bytes.len();
                }
                Content::List(items) => {
                    let list = heap.list(self.id(key));
                    let expected: Vec<_> = items.iter().map(|&item| self.value(item)).collect();
                    assert_eq!(list.items, expected);
                    size += size_of::<List>() + list.items.capacity() * 8;
                }
                Content::Map(items) => {
                    let map = heap.map(self.id(key));
                    let expected = items.iter().map(|&(key, value)| Entry {
                        key: self.value(key),
                        value: self.value(value),
                    });
                    assert_eq!(map.entries, expected.collect::<Vec<_>>());
                    size += size_of::<Map>() + map.entries.capacity() * 16;
                }
                &Content::Range(from, to, inclusive) => {
                    let range = heap.range(self.id(key));
                    assert_eq!((range.from, range.to), (from, to));
                    assert_eq!(range.inclusive, inclusive);
                    size += size_of::<Range>();
                }
                Content::Closure { function, upvalues } => {
                    let closure = heap.closure(self.id(key));
                    let expected: Vec<_> = upvalues.iter().map(|&key| self.upvalue(key)).collect();
                    assert_eq!(closure.function.0, *function);
                    assert_eq!(*closure.upvalues, *expected);
                    size += size_of::<Closure>() + size_of_val(&*closure.upvalues);
                }
                Content::Class {
                    name,
                    attributes,
                    superclass,
                    metaclass,
                    methods,
                } => {
                    let class = heap.class(self.id(key));
                    assert_eq!(class.name, self.value(*name));
                    assert_eq!(class.attributes, self.value(*attributes));
                    assert_eq!(class.superclass, superclass.map(|key| self.id(key)));
                    assert_eq!(class.metaclass, metaclass.map(|key| self.id(key)));
                    assert_eq!(class.methods.len(), methods.len());
                    for (method, expected) in class.methods.iter().zip(methods) {
                        match (method, expected) {
                            (Method::Block(closure, _), Some(key)) => {
                                assert_eq!(*closure, self.id(*key));
                            }
                            (Method::None, None) => (),
                            _ => panic!("wrong method"),
                        }
                    }
                    size += size_of::<Class>() + class.methods.capacity() * size_of::<Method>();
                }
                Content::Fiber {
                    closures,
                    stack,
                    upvalues,
                    caller,
                    error,
                } => {
                    let fiber = heap.fiber(self.id(key));
                    let running = match fiber.state {
                        State::New(closure) => Some(closure),
                        State::Suspended(frame) | State::Waiting(frame) => Some(frame.closure),
                        State::Running | State::Finished => None,
                    };
                    let frames = fiber.frames.iter().map(|frame| frame.closure);
                    let found: Vec<_> = frames.chain(running).collect();
                    let expected: Vec<_> = closures.iter().map(|&key| self.id(key)).collect();
                    assert_eq!(found, expected);
                    let expected: Vec<_> = stack.iter().map(|&item| self.value(item)).collect();
                    assert_eq!(fiber.stack, expected);
                    let expected: Vec<_> = upvalues.iter().map(|&key| self.upvalue(key)).collect();
                    assert_eq!(fiber.open_upvalues, expected);
                    assert_eq!(fiber.caller, caller.map(|key| self.id(key)));
                    assert_eq!(fiber.error, self.value(*error));
                    size += size_of::<Fiber>() + fiber.extra();
                }
                &Content::Upvalue(open, item) => {
                    match (*heap.upvalue(self.upvalue(key)), open) {
                        (Upvalue::Open { fiber, slot }, Some(open)) => {
                            assert_eq!((fiber, slot), (self.id(open.0), open.1));
                        }
                        (Upvalue::Closed(value), None) => assert_eq!(value, self.value(item)),
                        _ => panic!("wrong state of an upvalue"),
                    }
                    size += size_of::<Upvalue>();
                }
            }
        }
        assert_eq!(heap.size(), size);
    }

    fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            match self.random.below(4000) {
                0..=1799 => self.create(),
                1800..=3699 => self.mutate(),
                3700..=3995 => {
                    // An object that is no longer a root may still be in use.
                    let start = self.random.below(self.next);
                    let root = self.roots.range(start..).next().copied();
                    if let Some(root) = root {
                        self.roots.remove(&root);
                    }
                }
                _ => {
                    self.collect();
                    self.check();
                    if self.random.below(2) == 0 {
                        self.compact();
                        self.check();
                    }
                    // Drop many roots at times, so that the heap also shrinks.
                    if self.random.below(4) == 0 {
                        let kept = self.random.below(20);
                        let keys: Vec<_> = self.roots.iter().copied().collect();
                        self.roots = keys.into_iter().take(kept).collect();
                    }
                }
            }
        }
        self.check();
    }
}

#[test]
fn random_programs_keep_exactly_what_they_can_reach() {
    for seed in 1..=8 {
        let mut model = Model::new(seed);
        model.run(30_000);
        model.roots.clear();
        model.collect();
        model.check();
        assert_eq!(model.heap.size(), 0);
    }
}

#[test]
fn instances_of_all_sizes_are_separate() {
    let mut heap = Heap::new(Limits {
        max: usize::MAX,
        initial: 1 << 20,
        min: 1 << 10,
        growth: 50,
    });
    let class = heap.new_class(Class::default());
    // More than one chunk of the large ones.
    let mut instances = Vec::new();
    for round in 0..40 {
        for count in 0..=255 {
            let instance = heap.new_instance(class, count);
            for field in 0..count {
                let number = f64::from(round * 256 + i32::from(field));
                heap.set_field(instance, field, Value::number(number));
            }
            instances.push((instance, round, count));
        }
    }
    for _ in 0..3 {
        // Every other one is garbage.
        let mut keep = false;
        instances.retain(|_| {
            keep = !keep;
            keep
        });
        heap.collect(|heap| {
            for (instance, ..) in &instances {
                heap.mark((*instance).into());
            }
        });
        for &(instance, round, count) in &instances {
            assert_eq!(heap.instance_class(instance), class);
            for field in 0..count {
                let number = f64::from(round * 256 + i32::from(field));
                assert_eq!(heap.field(instance, field), Value::number(number));
            }
        }
        // Fresh instances don't show old contents or overlap.
        for count in 0..=255 {
            let instance = heap.new_instance(class, count);
            for field in 0..count {
                assert_eq!(heap.field(instance, field), Value::NULL);
                heap.set_field(instance, field, Value::TRUE);
            }
        }
    }
}

#[test]
fn a_slot_can_be_reused_any_number_of_times() {
    let mut heap = Heap::new(Limits {
        max: usize::MAX,
        initial: 1 << 20,
        min: 1 << 10,
        growth: 50,
    });
    // More often than there are generations.
    for round in 0..5000 {
        let class = heap.new_class(Class::default());
        let instance = heap.new_instance(class, 1);
        let text = heap.string(b"text");
        heap.set_field(instance, 0, text);
        for _ in 0..2 {
            heap.collect(|heap| heap.mark(instance.into()));
            assert_eq!(heap.instance_class(instance), class, "round {round}");
            assert_eq!(heap.field(instance, 0), text);
            assert_eq!(&*heap.str(text.as_object().unwrap()).bytes, b"text");
        }
        heap.collect(|_| ());
        assert_eq!(heap.size(), 0);
    }
}
