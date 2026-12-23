//! The objects of a VM, and the garbage collector.
//!
//! Memory grows by chunks of a fixed size, so that growing never copies what is
//! there. Indices are masked to the size of a chunk, which leaves the choice of
//! the chunk as the only bounds check.
//!
//! The collector marks and sweeps. It only runs when the interpreter calls
//! [`Heap::collect`], which it does between instructions. All values in use are
//! then in a place the interpreter knows. Allocating never collects.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::marker::PhantomData;

use crate::value::{Id, Kind, Value};
use crate::vm::{FunctionId, Primitive};

/// Marker type for instances, which are stored as plain words.
pub(crate) enum Instance {}

#[derive(Default)]
pub(crate) struct Str {
    pub(crate) bytes: Box<[u8]>,
}

#[derive(Default)]
pub(crate) struct List {
    pub(crate) items: Vec<Value>,
}

#[derive(Default)]
pub(crate) struct Range {
    pub(crate) from: f64,
    pub(crate) to: f64,
    pub(crate) inclusive: bool,
}

#[derive(Default)]
pub(crate) struct Closure {
    pub(crate) function: FunctionId,
    pub(crate) upvalues: Box<[Id<Upvalue>]>,
}

/// A variable that a closure captured.
#[derive(Clone, Copy)]
pub(crate) enum Upvalue {
    /// Still in this stack slot.
    Open(u32),
    Closed(Value),
}

impl Default for Upvalue {
    fn default() -> Self {
        Self::Closed(Value::NULL)
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Method {
    #[default]
    None,
    Primitive(Primitive),
    /// `Fn.call`: calls the receiver, which is a closure.
    CallFn,
    /// A method written in Wren, and where its code starts.
    Block(Id<Closure>, u32),
    /// A method that only returns this field of the receiver.
    GetField(u8),
    /// A method that only sets this field to its argument, and returns that.
    SetField(u8),
}

pub(crate) struct Class {
    /// A string.
    pub(crate) name: Value,
    pub(crate) superclass: Option<Id<Class>>,
    /// The class of this class. Only `None` while the first classes are set up.
    pub(crate) metaclass: Option<Id<Class>>,
    /// Including the inherited ones.
    pub(crate) num_fields: u8,
    /// Indexed by symbol. Includes the inherited ones.
    pub(crate) methods: Vec<Method>,
    pub(crate) attributes: Value,
}

impl Default for Class {
    fn default() -> Self {
        Self {
            name: Value::NULL,
            superclass: None,
            metaclass: None,
            num_fields: 0,
            methods: Vec::new(),
            attributes: Value::NULL,
        }
    }
}

/// Memory an object uses outside of its slot.
trait Extra {
    fn extra(&self) -> usize {
        0
    }
}

impl Extra for Str {
    fn extra(&self) -> usize {
        self.bytes.len()
    }
}
impl Extra for List {
    fn extra(&self) -> usize {
        self.items.capacity() * size_of::<Value>()
    }
}
impl Extra for Range {}
impl Extra for Closure {
    fn extra(&self) -> usize {
        size_of_val(&*self.upvalues)
    }
}
impl Extra for Upvalue {}
impl Extra for Class {
    fn extra(&self) -> usize {
        self.methods.capacity() * size_of::<Method>()
    }
}

/// Slots per chunk of an arena.
const CHUNK: usize = 256;
const BITS: usize = CHUNK / 64;

/// Which slots of a chunk are used and marked.
#[derive(Clone, Copy, Default)]
struct Bits {
    used: [u64; BITS],
    marked: [u64; BITS],
}

/// Objects of one type. Free slots hold the default value.
struct Arena<T> {
    chunks: Vec<Box<[T; CHUNK]>>,
    bits: Vec<Bits>,
    /// Every chunk before this one is full.
    first_free: usize,
    #[cfg(debug_assertions)]
    generations: Vec<[u16; CHUNK]>,
}

impl<T: Default + Extra> Arena<T> {
    const fn new() -> Self {
        Self {
            chunks: Vec::new(),
            bits: Vec::new(),
            first_free: 0,
            #[cfg(debug_assertions)]
            generations: Vec::new(),
        }
    }

    #[inline(always)]
    fn split(index: u32) -> (usize, usize) {
        (index as usize / CHUNK, index as usize % CHUNK)
    }

    #[inline(always)]
    fn check(&self, id: Id<T>) {
        #[cfg(debug_assertions)]
        {
            let (chunk, slot) = Self::split(id.index);
            assert_eq!(
                self.generations[chunk][slot], id.generation,
                "used after it was collected"
            );
        }
        let _ = id;
    }

    #[inline(always)]
    fn get(&self, id: Id<T>) -> &T {
        self.check(id);
        let (chunk, slot) = Self::split(id.index);
        &self.chunks[chunk][slot]
    }

    #[inline(always)]
    fn get_mut(&mut self, id: Id<T>) -> &mut T {
        self.check(id);
        let (chunk, slot) = Self::split(id.index);
        &mut self.chunks[chunk][slot]
    }

    fn id(&self, chunk: usize, slot: usize) -> Id<T> {
        Id {
            index: (chunk * CHUNK + slot) as u32,
            #[cfg(debug_assertions)]
            generation: self.generations[chunk][slot],
            object: PhantomData,
        }
    }

    fn insert(&mut self, object: T) -> Id<T> {
        while let Some(bits) = self.bits.get_mut(self.first_free) {
            if let Some(word) = bits.used.iter().position(|&used| used != u64::MAX) {
                let bit = bits.used[word].trailing_ones() as usize;
                bits.used[word] |= 1 << bit;
                let (chunk, slot) = (self.first_free, (word * 64 + bit) % CHUNK);
                self.chunks[chunk][slot] = object;
                return self.id(chunk, slot);
            }
            self.first_free += 1;
        }
        self.chunks.push(boxed_array(T::default));
        #[cfg(debug_assertions)]
        self.generations.push([0; CHUNK]);
        self.bits.push(Bits::default());
        self.insert(object)
    }

    /// Returns true if the object was not marked before.
    #[inline]
    fn mark(&mut self, id: Id<T>) -> bool {
        self.check(id);
        let (chunk, slot) = Self::split(id.index);
        let word = &mut self.bits[chunk].marked[slot / 64];
        let bit = 1 << (slot % 64);
        let new = *word & bit == 0;
        *word |= bit;
        new
    }

    /// Free all objects that aren't marked. Returns how many bytes that frees.
    fn sweep(&mut self) -> usize {
        let mut freed = 0;
        for (chunk, bits) in self.bits.iter_mut().enumerate() {
            for word in 0..BITS {
                let mut dead = bits.used[word] & !bits.marked[word];
                bits.used[word] = bits.marked[word];
                bits.marked[word] = 0;
                while dead != 0 {
                    let slot = (word * 64 + dead.trailing_zeros() as usize) % CHUNK;
                    dead &= dead - 1;
                    let object = core::mem::take(&mut self.chunks[chunk][slot]);
                    freed += size_of::<T>() + object.extra();
                    #[cfg(debug_assertions)]
                    {
                        let generation = &mut self.generations[chunk][slot];
                        *generation = (*generation + 1) & crate::value::GENERATION_MASK;
                    }
                }
            }
        }
        self.first_free = 0;
        freed
    }
}

/// An array that is never on the stack, unlike with `Box::new`.
fn boxed_array<T, const N: usize>(mut new: impl FnMut() -> T) -> Box<[T; N]> {
    let items: Box<[T]> = (0..N).map(|_| new()).collect();
    match items.try_into() {
        Ok(array) => array,
        Err(_) => unreachable!("it has N items"),
    }
}

/// Words per chunk of instances.
const WORDS: usize = 4096;
/// An instance has at most 255 fields and a header.
const MAX_STRIDE: usize = 256;

/// Stores instances as a header followed by their fields. Each chunk is for
/// instances of one size, and an instance is identified by the index of its
/// header among all words.
struct Instances {
    chunks: Vec<Box<[u64; WORDS]>>,
    /// The size of the instances in each chunk, in words.
    strides: Vec<u16>,
    /// The first free slot per stride. Its header refers to the next one.
    free: [u32; MAX_STRIDE + 1],
}

/// The end of a list of free slots.
const NO_SLOT: u32 = u32::MAX;

/// The first word of an instance: the index of its class in the lower half, or
/// of the next free slot. Then come these flags, and in debug builds the
/// generation of the slot and that of the class.
#[derive(Clone, Copy)]
struct Header(u64);

impl Header {
    const USED: u64 = 1 << 32;
    const MARKED: u64 = 1 << 33;

    #[cfg(debug_assertions)]
    fn generation(self) -> u16 {
        (self.0 >> 34) as u16 & crate::value::GENERATION_MASK
    }

    fn free(next: u32, #[cfg(debug_assertions)] generation: u16) -> Self {
        #[cfg(debug_assertions)]
        return Self(u64::from(next) | u64::from(generation) << 34);
        #[cfg(not(debug_assertions))]
        Self(u64::from(next))
    }

    fn with_class(self, class: Id<Class>) -> Self {
        let header = self.0 & !u64::from(u32::MAX) | Self::USED | u64::from(class.index);
        #[cfg(debug_assertions)]
        let header = header | u64::from(class.generation) << 46;
        Self(header)
    }

    #[inline(always)]
    fn class(self) -> Id<Class> {
        Id {
            index: self.0 as u32,
            #[cfg(debug_assertions)]
            generation: (self.0 >> 46) as u16 & crate::value::GENERATION_MASK,
            object: PhantomData,
        }
    }
}

impl Instances {
    const fn new() -> Self {
        Self {
            chunks: Vec::new(),
            strides: Vec::new(),
            free: [NO_SLOT; MAX_STRIDE + 1],
        }
    }

    #[inline(always)]
    fn split(word: usize) -> (usize, usize) {
        (word / WORDS, word % WORDS)
    }

    #[inline(always)]
    fn check(&self, id: Id<Instance>) {
        #[cfg(debug_assertions)]
        {
            let (chunk, word) = Self::split(id.index as usize);
            let header = Header(self.chunks[chunk][word]);
            assert!(
                header.0 & Header::USED != 0 && header.generation() == id.generation,
                "used after it was collected"
            );
        }
        let _ = id;
    }

    #[inline(always)]
    fn header(&self, id: Id<Instance>) -> Header {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize);
        Header(self.chunks[chunk][word])
    }

    #[inline(always)]
    fn field(&self, id: Id<Instance>, field: u8) -> Value {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize + 1 + usize::from(field));
        Value::from_bits(self.chunks[chunk][word])
    }

    #[inline(always)]
    fn set_field(&mut self, id: Id<Instance>, field: u8, value: Value) {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize + 1 + usize::from(field));
        self.chunks[chunk][word] = value.to_bits();
    }

    #[inline]
    fn insert(&mut self, class: Id<Class>, num_fields: u8) -> Id<Instance> {
        let stride = usize::from(num_fields) + 1;
        if self.free[stride] == NO_SLOT {
            self.grow(stride);
        }
        let index = self.free[stride];
        let (chunk, word) = Self::split(index as usize);
        let slot = &mut self.chunks[chunk][word..word + stride];
        let free = Header(slot[0]);
        self.free[stride] = free.0 as u32;
        slot[0] = free.with_class(class).0;
        slot[1..].fill(Value::NULL.to_bits());
        Id {
            index,
            #[cfg(debug_assertions)]
            generation: free.generation(),
            object: PhantomData,
        }
    }

    #[cold]
    fn grow(&mut self, stride: usize) {
        let base = self.chunks.len() * WORDS;
        let mut chunk: Box<[u64; WORDS]> = boxed_array(|| 0);
        let last = WORDS / stride - 1;
        for slot in 0..=last {
            let next = if slot == last {
                self.free[stride]
            } else {
                (base + (slot + 1) * stride) as u32
            };
            chunk[slot * stride] = Header::free(
                next,
                #[cfg(debug_assertions)]
                0,
            )
            .0;
        }
        self.free[stride] = base as u32;
        self.chunks.push(chunk);
        self.strides.push(stride as u16);
    }

    #[inline]
    fn mark(&mut self, id: Id<Instance>) -> bool {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize);
        let header = &mut self.chunks[chunk][word];
        let new = *header & Header::MARKED == 0;
        *header |= Header::MARKED;
        new
    }

    fn sweep(&mut self) -> usize {
        let mut freed = 0;
        self.free = [NO_SLOT; MAX_STRIDE + 1];
        // Backwards, so that the lists of free slots go forwards.
        for (index, chunk) in self.chunks.iter_mut().enumerate().rev() {
            let stride = usize::from(self.strides[index]);
            for slot in (0..WORDS / stride).rev() {
                let word = slot * stride;
                let header = Header(chunk[word]);
                if header.0 & Header::MARKED != 0 {
                    chunk[word] &= !Header::MARKED;
                    continue;
                }
                let used = header.0 & Header::USED != 0;
                freed += if used { stride * 8 } else { 0 };
                chunk[word] = Header::free(
                    self.free[stride],
                    #[cfg(debug_assertions)]
                    {
                        (header.generation() + u16::from(used)) & crate::value::GENERATION_MASK
                    },
                )
                .0;
                self.free[stride] = (index * WORDS + word) as u32;
            }
        }
        freed
    }
}

/// How large the heap may get, and when to collect garbage.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The size at which to collect for the first time, in bytes.
    pub(crate) initial: usize,
    /// Never collect below this size.
    pub(crate) min: usize,
    /// How much the heap may grow until the next collection, in percent of what
    /// is in use after the last one.
    pub(crate) growth: usize,
    /// Collect at this size, no matter how much is in use after the last time.
    pub(crate) max: usize,
}

pub(crate) struct Heap {
    instances: Instances,
    strings: Arena<Str>,
    lists: Arena<List>,
    ranges: Arena<Range>,
    closures: Arena<Closure>,
    upvalues: Arena<Upvalue>,
    classes: Arena<Class>,
    /// Marked objects whose references are not marked yet.
    gray: Vec<Value>,
    /// Bytes in use by objects.
    size: usize,
    /// The size at which to collect next.
    threshold: usize,
    limits: Limits,
}

/// Accessors for the objects of a type.
macro_rules! objects {
    ($($arena:ident: $type:ident, $new:ident, $get:ident, $get_mut:ident;)*) => {
        $(
            #[inline]
            pub(crate) fn $new(&mut self, object: $type) -> Id<$type> {
                self.size += size_of::<$type>() + object.extra();
                self.$arena.insert(object)
            }

            #[inline(always)]
            pub(crate) fn $get(&self, id: Id<$type>) -> &$type {
                self.$arena.get(id)
            }

            /// Changing how much memory the object uses must be reported to
            /// [`Heap::resized`].
            #[inline(always)]
            pub(crate) fn $get_mut(&mut self, id: Id<$type>) -> &mut $type {
                self.$arena.get_mut(id)
            }
        )*
    };
}

impl Heap {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            instances: Instances::new(),
            strings: Arena::new(),
            lists: Arena::new(),
            ranges: Arena::new(),
            closures: Arena::new(),
            upvalues: Arena::new(),
            classes: Arena::new(),
            gray: Vec::new(),
            size: 0,
            threshold: limits.initial.min(limits.max),
            limits,
        }
    }

    objects! {
        strings: Str, new_str, str, str_mut;
        lists: List, new_list, list, list_mut;
        ranges: Range, new_range, range, range_mut;
        closures: Closure, new_closure, closure, closure_mut;
        upvalues: Upvalue, new_upvalue, upvalue, upvalue_mut;
        classes: Class, new_class, class, class_mut;
    }

    /// A string value with these bytes, which don't have to be valid UTF-8.
    pub(crate) fn string(&mut self, bytes: &[u8]) -> Value {
        self.new_str(Str {
            bytes: bytes.into(),
        })
        .into()
    }

    /// The fields are `null`.
    #[inline]
    pub(crate) fn new_instance(&mut self, class: Id<Class>, num_fields: u8) -> Id<Instance> {
        self.size += (usize::from(num_fields) + 1) * size_of::<u64>();
        self.instances.insert(class, num_fields)
    }

    #[inline(always)]
    pub(crate) fn instance_class(&self, id: Id<Instance>) -> Id<Class> {
        self.instances.header(id).class()
    }

    /// `field` must be less than the number of fields.
    #[inline(always)]
    pub(crate) fn field(&self, id: Id<Instance>, field: u8) -> Value {
        self.instances.field(id, field)
    }

    /// `field` must be less than the number of fields.
    #[inline(always)]
    pub(crate) fn set_field(&mut self, id: Id<Instance>, field: u8, value: Value) {
        self.instances.set_field(id, field, value);
    }

    #[inline]
    pub(crate) fn push(&mut self, list: Id<List>, value: Value) {
        let items = &mut self.lists.get_mut(list).items;
        let before = items.capacity();
        items.push(value);
        let grown = items.capacity() - before;
        self.size += grown * size_of::<Value>();
    }

    /// Report that an object changed how much memory it uses.
    pub(crate) fn resized(&mut self, before: usize, after: usize) {
        self.size = (self.size + after).saturating_sub(before);
    }

    /// Bytes in use by objects, including those that can be collected.
    pub(crate) fn size(&self) -> usize {
        self.size
    }

    #[inline(always)]
    pub(crate) fn should_collect(&self) -> bool {
        self.size >= self.threshold
    }

    /// Collect at the next chance.
    pub(crate) fn collect_soon(&mut self) {
        self.threshold = 0;
    }

    /// Collect garbage. `mark_roots` has to call [`Heap::mark`] with everything
    /// that is in use.
    pub(crate) fn collect(&mut self, mark_roots: impl FnOnce(&mut Self)) {
        mark_roots(self);
        while let Some(value) = self.gray.pop() {
            self.trace(value);
        }
        let freed = self.instances.sweep()
            + self.strings.sweep()
            + self.lists.sweep()
            + self.ranges.sweep()
            + self.closures.sweep()
            + self.upvalues.sweep()
            + self.classes.sweep();
        self.size = self.size.saturating_sub(freed);
        let growth = self.size / 100 * self.limits.growth;
        self.threshold = (self.size + growth)
            .max(self.limits.min)
            .min(self.limits.max);
    }

    #[inline]
    pub(crate) fn mark(&mut self, value: Value) {
        let Some(kind) = value.kind() else { return };
        macro_rules! mark {
            ($arena:ident) => {
                value.as_object().is_some_and(|id| self.$arena.mark(id))
            };
        }
        let new = match kind {
            Kind::Instance => mark!(instances),
            Kind::List => mark!(lists),
            Kind::Closure => mark!(closures),
            Kind::Class => mark!(classes),
            Kind::String => mark!(strings),
            Kind::Range => mark!(ranges),
            Kind::Map | Kind::Fiber => false,
        };
        // Strings and ranges refer to nothing.
        if new && !matches!(kind, Kind::String | Kind::Range) {
            self.gray.push(value);
        }
    }

    pub(crate) fn mark_upvalue(&mut self, id: Id<Upvalue>) {
        if self.upvalues.mark(id) {
            if let Upvalue::Closed(value) = *self.upvalues.get(id) {
                self.mark(value);
            }
        }
    }

    fn trace(&mut self, value: Value) {
        if let Some(id) = value.as_object::<Instance>() {
            self.mark(self.instance_class(id).into());
            let (chunk, _) = Instances::split(id.index as usize);
            for field in 1..self.instances.strides[chunk] {
                self.mark(self.field(id, (field - 1) as u8));
            }
        } else if let Some(id) = value.as_object::<List>() {
            for index in 0..self.list(id).items.len() {
                self.mark(self.list(id).items[index]);
            }
        } else if let Some(id) = value.as_object::<Closure>() {
            for index in 0..self.closure(id).upvalues.len() {
                self.mark_upvalue(self.closure(id).upvalues[index]);
            }
        } else if let Some(id) = value.as_object::<Class>() {
            let class = self.class(id);
            let (name, attributes) = (class.name, class.attributes);
            let (superclass, metaclass) = (class.superclass, class.metaclass);
            self.mark(name);
            self.mark(attributes);
            for class in [superclass, metaclass].into_iter().flatten() {
                self.mark(class.into());
            }
            for index in 0..self.class(id).methods.len() {
                if let Method::Block(closure, _) = self.class(id).methods[index] {
                    self.mark(closure.into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heap() -> Heap {
        Heap::new(Limits {
            initial: 1 << 20,
            min: 1 << 10,
            growth: 50,
            max: usize::MAX,
        })
    }

    #[test]
    fn what_is_reachable_survives() {
        let mut heap = heap();
        let class = heap.new_class(Class::default());
        let list = heap.new_list(List::default());
        // Several chunks, linked to a list.
        let mut last = Value::NULL;
        for number in 0..5000 {
            let instance = heap.new_instance(class, 3);
            heap.set_field(instance, 0, last);
            heap.set_field(instance, 2, Value::number(f64::from(number)));
            last = instance.into();
            heap.new_instance(class, 3);
        }
        heap.push(list, last);
        let before = heap.size();
        heap.collect(|heap| heap.mark(list.into()));
        assert_eq!(before - heap.size(), 5000 * 4 * 8);

        let mut value = heap.list(list).items[0];
        for number in (0..5000).rev() {
            let instance = value.as_object::<Instance>().unwrap();
            assert_eq!(heap.instance_class(instance), class);
            assert_eq!(heap.field(instance, 1), Value::NULL);
            assert_eq!(heap.field(instance, 2).as_number(), Some(f64::from(number)));
            value = heap.field(instance, 0);
        }
        assert_eq!(value, Value::NULL);
        heap.collect(|_| ());
        assert_eq!(heap.size(), 0);
    }

    #[test]
    fn freed_memory_is_reused() {
        let mut heap = heap();
        for _ in 0..100 {
            let class = heap.new_class(Class::default());
            for _ in 0..1000 {
                heap.string(b"text");
                heap.new_instance(class, 7);
            }
            heap.collect(|_| ());
        }
        assert_eq!(heap.strings.chunks.len(), 4);
        assert_eq!(heap.instances.chunks.len(), 2);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "used after it was collected")]
    fn using_a_collected_object_panics() {
        let mut heap = heap();
        let value = heap.string(b"text");
        heap.collect(|_| ());
        heap.string(b"other");
        heap.str(value.as_object().unwrap());
    }
}
