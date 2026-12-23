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
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::any::Any;
use core::cell::Cell;
use core::ffi::c_char;
use core::marker::PhantomData;

use crate::fibers::{Fiber, State, Switch};
use crate::host::MethodFn;
use crate::value::{Id, Kind, Value};
use crate::vm::{FunctionId, Primitive, Stats};

/// Marker type for instances, which are stored as plain words.
pub(crate) enum Instance {}

#[derive(Default)]
pub(crate) struct Str {
    pub(crate) bytes: Box<[u8]>,
    /// The hash of the bytes, or 0 if it was not needed yet.
    hash: Cell<u32>,
}

impl Str {
    pub(crate) fn new(bytes: Box<[u8]>) -> Self {
        let hash = Cell::new(0);
        Self { bytes, hash }
    }

    #[inline]
    pub(crate) fn hash(&self) -> u32 {
        if self.hash.get() == 0 {
            self.hash.set(hash_bytes(&self.bytes));
        }
        self.hash.get()
    }
}

/// FNV-1a like upstream, because scripts can see the order of maps, which depends
/// on it. Upstream treats bytes as `char`, whose sign depends on the platform.
pub(crate) fn hash_bytes(bytes: &[u8]) -> u32 {
    bytes.iter().fold(2_166_136_261, |hash, &byte| {
        (hash ^ byte as c_char as u32).wrapping_mul(16_777_619)
    })
}

#[derive(Default)]
pub(crate) struct List {
    pub(crate) items: Vec<Value>,
}

/// A hash table. See the methods of `Map` for how it is used.
#[derive(Default)]
pub(crate) struct Map {
    /// Either none, or a power of two.
    pub(crate) entries: Vec<Entry>,
    /// How many keys there are.
    pub(crate) count: usize,
}

/// The key is [`Value::UNDEFINED`] if there is none.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Entry {
    pub(crate) key: Value,
    pub(crate) value: Value,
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
    /// Still in this slot of the stack of a fiber.
    Open {
        fiber: Id<Fiber>,
        slot: u32,
    },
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
    /// A method that continues with another fiber.
    Switch(Switch),
    /// A method that only returns this field of the receiver.
    GetField(u8),
    /// A method that only sets this field to its argument, and returns that.
    SetField(u8),
    /// A foreign method that can't call Wren. The others are blocks.
    Foreign(MethodFn),
}

/// An object of a foreign class.
#[derive(Default)]
pub(crate) struct Foreign {
    /// Only `None` in free slots, like the data.
    pub(crate) class: Option<Id<Class>>,
    /// A `RefCell` with the Rust object. Methods that use it while Wren code runs
    /// share it.
    pub(crate) data: Option<Rc<dyn Any>>,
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
    /// For a foreign class, what creates its objects, as an index in
    /// [`Program::foreign_methods`](crate::loader::Program::foreign_methods).
    pub(crate) allocate: Option<u32>,
    /// The names of the fields that are not inherited, if a debugger knows them.
    #[cfg(feature = "debugger")]
    pub(crate) fields: Option<Rc<[alloc::string::String]>>,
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
            allocate: None,
            #[cfg(feature = "debugger")]
            fields: None,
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
impl Extra for Map {
    fn extra(&self) -> usize {
        self.entries.capacity() * size_of::<Entry>()
    }
}
impl Extra for Range {}
impl Extra for Closure {
    fn extra(&self) -> usize {
        size_of_val(&*self.upvalues)
    }
}
impl Extra for Upvalue {}
impl Extra for Foreign {
    fn extra(&self) -> usize {
        // With the reference counts.
        let data = self.data.as_deref();
        data.map_or(0, |data| size_of_val(data) + 2 * size_of::<usize>())
    }
}
impl Extra for Class {
    fn extra(&self) -> usize {
        self.methods.capacity() * size_of::<Method>()
    }
}

impl Extra for Fiber {
    fn extra(&self) -> usize {
        self.extra()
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
        assert!(
            self.chunks.len() < u32::MAX as usize / CHUNK,
            "too many objects"
        );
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
                freed += dead.count_ones() as usize * size_of::<T>();
                if !core::mem::needs_drop::<T>() && cfg!(not(debug_assertions)) {
                    continue;
                }
                while dead != 0 {
                    let slot = (word * 64 + dead.trailing_zeros() as usize) % CHUNK;
                    dead &= dead - 1;
                    let object = core::mem::take(&mut self.chunks[chunk][slot]);
                    freed += object.extra();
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
/// The words of a chunk are divided in groups, with a bit for each word.
const GROUPS: usize = WORDS / 64;

/// Which words of a chunk are headers of instances that are in use, or marked.
#[derive(Clone, Copy)]
struct InstanceBits {
    used: [u64; GROUPS],
    marked: [u64; GROUPS],
}

/// Free slots for instances of one size.
#[derive(Clone, Copy)]
struct FreeSlots {
    /// The free slots in the current group. They already count as used.
    bits: u64,
    /// The index of the first word of the current group.
    base: u32,
    /// The next chunk with free slots.
    next: u32,
}

impl FreeSlots {
    const NONE: Self = Self {
        bits: 0,
        base: WORDS as u32 - 64,
        next: NO_CHUNK,
    };
}

/// The end of a list of chunks.
const NO_CHUNK: u32 = u32::MAX;

/// Stores instances as a header followed by their fields. Each chunk is for
/// instances of one size, and an instance is identified by the index of its
/// header among all words.
///
/// The header is the index of the class. In debug builds, the generation of the
/// class is in the upper half.
struct Instances {
    chunks: Vec<Box<[u64; WORDS]>>,
    bits: Vec<InstanceBits>,
    /// The size of the instances in each chunk, in words.
    strides: Vec<u16>,
    /// For each chunk, the next one in the same list.
    next: Vec<u32>,
    /// Indexed by the size of the instances in words.
    free: [FreeSlots; MAX_STRIDE + 1],
    /// The first chunk without instances. It can be used for any size.
    empty: u32,
    #[cfg(debug_assertions)]
    generations: Vec<Box<[u16; WORDS]>>,
}

fn instance_header(class: Id<Class>) -> u64 {
    #[cfg(debug_assertions)]
    return u64::from(class.generation) << 32 | u64::from(class.index);
    #[cfg(not(debug_assertions))]
    u64::from(class.index)
}

#[inline(always)]
fn class_in_header(header: u64) -> Id<Class> {
    Id {
        index: header as u32,
        #[cfg(debug_assertions)]
        generation: (header >> 32) as u16,
        object: PhantomData,
    }
}

impl Instances {
    const fn new() -> Self {
        Self {
            chunks: Vec::new(),
            bits: Vec::new(),
            strides: Vec::new(),
            next: Vec::new(),
            free: [FreeSlots::NONE; MAX_STRIDE + 1],
            empty: NO_CHUNK,
            #[cfg(debug_assertions)]
            generations: Vec::new(),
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
            assert!(
                self.bits[chunk].used[word / 64] & 1 << (word % 64) != 0
                    && self.generations[chunk][word] == id.generation,
                "used after it was collected"
            );
        }
        let _ = id;
    }

    #[inline(always)]
    fn class(&self, id: Id<Instance>) -> Id<Class> {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize);
        class_in_header(self.chunks[chunk][word])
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
        if self.free[stride].bits == 0 {
            self.find_free(stride);
        }
        let free = &mut self.free[stride];
        let index = free.base + free.bits.trailing_zeros();
        free.bits &= free.bits - 1;
        let (chunk, word) = Self::split(index as usize);
        let slot = &mut self.chunks[chunk][word..word + stride];
        slot[0] = instance_header(class);
        slot[1..].fill(Value::NULL.to_bits());
        Id {
            index,
            #[cfg(debug_assertions)]
            generation: self.generations[chunk][word],
            object: PhantomData,
        }
    }

    /// Go to the next group with free slots of this size.
    #[inline(never)]
    fn find_free(&mut self, stride: usize) {
        let slots = WORDS / stride;
        let mut free = self.free[stride];
        while free.bits == 0 {
            let (mut chunk, word) = Self::split(free.base as usize);
            let mut group = word / 64 + 1;
            if group == GROUPS {
                if free.next == NO_CHUNK {
                    free.next = self.empty_chunk(stride);
                }
                chunk = free.next as usize;
                free.next = self.next[chunk];
                group = 0;
            }
            let start = group * 64;
            let mut slot = start.div_ceil(stride);
            while slot < slots && slot * stride < start + 64 {
                free.bits |= 1 << (slot * stride - start);
                slot += 1;
            }
            let used = &mut self.bits[chunk].used[group];
            free.bits &= !*used;
            *used |= free.bits;
            free.base = (chunk * WORDS + start) as u32;
        }
        self.free[stride] = free;
    }

    /// A chunk for instances of this size. It is not in any list.
    fn empty_chunk(&mut self, stride: usize) -> u32 {
        if self.empty != NO_CHUNK {
            let chunk = self.empty as usize;
            self.empty = core::mem::replace(&mut self.next[chunk], NO_CHUNK);
            self.strides[chunk] = stride as u16;
            return chunk as u32;
        }
        let chunk = self.chunks.len();
        assert!(chunk < u32::MAX as usize / WORDS, "too many objects");
        self.chunks.push(boxed_array(|| 0));
        self.bits.push(InstanceBits {
            used: [0; GROUPS],
            marked: [0; GROUPS],
        });
        self.strides.push(stride as u16);
        self.next.push(NO_CHUNK);
        #[cfg(debug_assertions)]
        self.generations.push(boxed_array(|| 0));
        chunk as u32
    }

    #[inline]
    fn mark(&mut self, id: Id<Instance>) -> bool {
        self.check(id);
        let (chunk, word) = Self::split(id.index as usize);
        let group = &mut self.bits[chunk].marked[word / 64];
        let bit = 1 << (word % 64);
        let new = *group & bit == 0;
        *group |= bit;
        new
    }

    fn sweep(&mut self) -> usize {
        for free in &mut self.free {
            let (chunk, word) = Self::split(free.base as usize);
            if free.bits != 0 {
                self.bits[chunk].used[word / 64] &= !free.bits;
            }
            *free = FreeSlots::NONE;
        }
        self.empty = NO_CHUNK;
        let mut freed = 0;
        // Backwards, so that the lists go forwards.
        for (chunk, bits) in self.bits.iter_mut().enumerate().rev() {
            let stride = usize::from(self.strides[chunk]);
            let (mut dead, mut live) = (0, 0);
            for group in 0..GROUPS {
                let unmarked = bits.used[group] & !bits.marked[group];
                dead += unmarked.count_ones() as usize;
                live += bits.marked[group].count_ones() as usize;
                bits.used[group] = bits.marked[group];
                bits.marked[group] = 0;
                #[cfg(debug_assertions)]
                for bit in (0..64).filter(|bit| unmarked & 1 << bit != 0) {
                    let generation = &mut self.generations[chunk][group * 64 + bit];
                    *generation = (*generation + 1) & crate::value::GENERATION_MASK;
                }
            }
            freed += dead * stride * size_of::<u64>();
            let list = if live == 0 {
                &mut self.empty
            } else if live < WORDS / stride {
                &mut self.free[stride].next
            } else {
                continue;
            };
            self.next[chunk] = core::mem::replace(list, chunk as u32);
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
    maps: Arena<Map>,
    ranges: Arena<Range>,
    closures: Arena<Closure>,
    upvalues: Arena<Upvalue>,
    classes: Arena<Class>,
    fibers: Arena<Fiber>,
    foreigns: Arena<Foreign>,
    /// Marked objects whose references are not marked yet.
    gray: Vec<Value>,
    /// Bytes in use by objects.
    size: usize,
    /// The largest that `size` was before it last shrank.
    peak: usize,
    /// The size at which to collect next.
    threshold: usize,
    limits: Limits,
    collections: usize,
    /// Returns the time in seconds. Collections are only timed if it is there.
    clock: Option<fn() -> f64>,
    total_pause: f64,
    longest_pause: f64,
}

/// Accessors for the objects of a type.
macro_rules! objects {
    ($($arena:ident: $type:ident, $new:ident, $get:ident $(, $get_mut:ident)?;)*) => {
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

            $(/// Changing how much memory the object uses must be reported to
            /// [`Heap::resized`].
            #[inline(always)]
            pub(crate) fn $get_mut(&mut self, id: Id<$type>) -> &mut $type {
                self.$arena.get_mut(id)
            })?
        )*
    };
}

impl Heap {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            instances: Instances::new(),
            strings: Arena::new(),
            lists: Arena::new(),
            maps: Arena::new(),
            ranges: Arena::new(),
            closures: Arena::new(),
            upvalues: Arena::new(),
            classes: Arena::new(),
            fibers: Arena::new(),
            foreigns: Arena::new(),
            gray: Vec::new(),
            size: 0,
            peak: 0,
            threshold: limits.initial.min(limits.max),
            limits,
            collections: 0,
            clock: None,
            total_pause: 0.0,
            longest_pause: 0.0,
        }
    }

    objects! {
        strings: Str, new_str, str;
        lists: List, new_list, list, list_mut;
        maps: Map, new_map, map, map_mut;
        ranges: Range, new_range, range;
        closures: Closure, new_closure, closure, closure_mut;
        upvalues: Upvalue, new_upvalue, upvalue, upvalue_mut;
        classes: Class, new_class, class, class_mut;
        fibers: Fiber, new_fiber, fiber, fiber_mut;
        foreigns: Foreign, new_foreign, foreign;
    }

    /// A string value with these bytes, which don't have to be valid UTF-8.
    pub(crate) fn string(&mut self, bytes: &[u8]) -> Value {
        self.new_str(Str::new(bytes.into())).into()
    }

    /// The fields are `null`.
    #[inline]
    pub(crate) fn new_instance(&mut self, class: Id<Class>, num_fields: u8) -> Id<Instance> {
        self.size += (usize::from(num_fields) + 1) * size_of::<u64>();
        self.instances.insert(class, num_fields)
    }

    #[inline(always)]
    pub(crate) fn instance_class(&self, id: Id<Instance>) -> Id<Class> {
        self.instances.class(id)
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
        if after < before {
            self.peak = self.peak.max(self.size);
        }
        self.size = (self.size + after).saturating_sub(before);
    }

    /// Bytes in use by objects, including those that can be collected.
    pub(crate) fn size(&self) -> usize {
        self.size
    }

    /// Time collections with a function that returns the time in seconds.
    pub(crate) fn time_collections(&mut self, clock: fn() -> f64) {
        self.clock = Some(clock);
    }

    pub(crate) fn stats(&self) -> Stats {
        Stats {
            peak_heap_size: self.peak.max(self.size),
            collections: self.collections,
            total_pause: self.total_pause,
            longest_pause: self.longest_pause,
        }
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
        let start = self.clock.map(|clock| clock());
        self.peak = self.peak.max(self.size);
        self.collections += 1;
        mark_roots(self);
        // Taken out, so that marking can change the rest of the heap.
        let chunks = core::mem::take(&mut self.instances.chunks);
        while let Some(value) = self.gray.pop() {
            self.trace(value, &chunks);
        }
        self.instances.chunks = chunks;
        let freed = self.instances.sweep()
            + self.strings.sweep()
            + self.lists.sweep()
            + self.maps.sweep()
            + self.ranges.sweep()
            + self.closures.sweep()
            + self.upvalues.sweep()
            + self.classes.sweep()
            + self.fibers.sweep()
            + self.foreigns.sweep();
        self.size = self.size.saturating_sub(freed);
        let growth = (self.size / 100).saturating_mul(self.limits.growth);
        self.threshold = self
            .size
            .saturating_add(growth)
            .max(self.limits.min)
            .min(self.limits.max);
        if let (Some(clock), Some(start)) = (self.clock, start) {
            let pause = clock() - start;
            self.total_pause += pause;
            self.longest_pause = self.longest_pause.max(pause);
        }
    }

    #[inline(always)]
    pub(crate) fn mark(&mut self, value: Value) {
        if let Some(kind) = value.kind() {
            self.mark_object(value, kind);
        }
    }

    #[inline(always)]
    fn mark_object(&mut self, value: Value, kind: Kind) {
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
            Kind::Fiber => mark!(fibers),
            Kind::Foreign => mark!(foreigns),
            Kind::Map => mark!(maps),
        };
        // Strings and ranges refer to nothing.
        if new && !matches!(kind, Kind::String | Kind::Range) {
            self.gray.push(value);
        }
    }

    pub(crate) fn mark_upvalue(&mut self, id: Id<Upvalue>) {
        if self.upvalues.mark(id) {
            match *self.upvalues.get(id) {
                Upvalue::Closed(value) => self.mark(value),
                Upvalue::Open { fiber, .. } => self.mark(fiber.into()),
            }
        }
    }

    /// Mark what an object refers to. `instances` are the chunks of instances.
    fn trace(&mut self, value: Value, instances: &[Box<[u64; WORDS]>]) {
        if let Some(id) = value.as_object::<Instance>() {
            let (chunk, word) = Instances::split(id.index as usize);
            let stride = usize::from(self.instances.strides[chunk]);
            let slot = &instances[chunk][word..word + stride];
            self.mark(class_in_header(slot[0]).into());
            // Backwards, so that the first field is traced next. Programs often
            // create objects in that order, which makes them neighbors in memory.
            for &field in slot[1..].iter().rev() {
                self.mark(Value::from_bits(field));
            }
        } else if let Some(id) = value.as_object::<List>() {
            // Moves the array out of the list and back, not its items.
            let items = core::mem::take(&mut self.list_mut(id).items);
            for &item in &items {
                self.mark(item);
            }
            self.list_mut(id).items = items;
        } else if let Some(id) = value.as_object::<Map>() {
            let entries = core::mem::take(&mut self.map_mut(id).entries);
            for entry in &entries {
                self.mark(entry.key);
                self.mark(entry.value);
            }
            self.map_mut(id).entries = entries;
        } else if let Some(id) = value.as_object::<Closure>() {
            let upvalues = core::mem::take(&mut self.closure_mut(id).upvalues);
            for &upvalue in &upvalues {
                self.mark_upvalue(upvalue);
            }
            self.closure_mut(id).upvalues = upvalues;
        } else if let Some(id) = value.as_object::<Class>() {
            let class = core::mem::take(self.class_mut(id));
            self.mark(class.name);
            self.mark(class.attributes);
            for class in [class.superclass, class.metaclass].into_iter().flatten() {
                self.mark(class.into());
            }
            for method in &class.methods {
                if let Method::Block(closure, _) = *method {
                    self.mark(closure.into());
                }
            }
            *self.class_mut(id) = class;
        } else if let Some(id) = value.as_object::<Fiber>() {
            let mut fiber = core::mem::take(self.fiber_mut(id));
            match fiber.state {
                State::New(closure) => self.mark(closure.into()),
                State::Suspended(frame) | State::Waiting(frame) => {
                    self.mark(frame.closure.into());
                }
                State::Running | State::Finished => (),
            }
            for frame in &fiber.frames {
                self.mark(frame.closure.into());
            }
            for &upvalue in &fiber.open_upvalues {
                self.mark_upvalue(upvalue);
            }
            // No slot may ever refer to an object that was collected.
            let (used, unused) = fiber.split_stack();
            unused.fill(Value::NULL);
            for &mut value in used {
                self.mark(value);
            }
            self.mark(fiber.error);
            if let Some(caller) = fiber.caller {
                self.mark(caller.into());
            }
            *self.fiber_mut(id) = fiber;
        } else if let Some(id) = value.as_object::<Foreign>() {
            if let Some(class) = self.foreign(id).class {
                self.mark(class.into());
            }
        }
    }
}

#[cfg(test)]
mod measure;
#[cfg(test)]
mod model;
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
    fn foreign_objects_are_dropped_and_keep_their_class() {
        let mut heap = heap();
        let size = heap.size();
        let name = heap.string(b"Foreign");
        let class = heap.new_class(Class {
            name,
            ..Class::default()
        });
        let data = Rc::new(());
        let [kept, _] = [(); 2].map(|()| {
            heap.new_foreign(Foreign {
                class: Some(class),
                data: Some(Rc::new((data.clone(), [0u8; 1000]))),
            })
        });
        assert!(heap.size() > size + 2000);
        heap.collect(|heap| heap.mark(kept.into()));
        assert_eq!(Rc::strong_count(&data), 2);
        assert_eq!(heap.str(name.as_object().unwrap()).bytes[..], *b"Foreign");
        assert_eq!(heap.class(class).name, name);
        heap.collect(|_| ());
        assert_eq!((Rc::strong_count(&data), heap.size()), (1, 0));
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
    fn freed_memory_is_reused_for_instances_of_any_size() {
        let mut heap = heap();
        let class = heap.new_class(Class::default());
        for size in 0..=255 {
            for _ in 0..200 {
                let instance = heap.new_instance(class, size);
                assert!((0..size).all(|field| heap.field(instance, field) == Value::NULL));
            }
            heap.collect(|heap| heap.mark(class.into()));
        }
        // Enough for 200 instances of the largest size.
        assert_eq!(heap.instances.chunks.len(), 13);
    }

    #[test]
    fn statistics_cover_all_collections() {
        use core::sync::atomic::{AtomicU32, Ordering};
        static SECONDS: AtomicU32 = AtomicU32::new(0);

        let mut heap = heap();
        heap.string(&[0; 1000]);
        let peak = heap.size();
        heap.collect(|_| ());
        heap.time_collections(|| f64::from(SECONDS.load(Ordering::Relaxed)));
        for pause in [3, 5, 1] {
            heap.collect(|_| {
                SECONDS.fetch_add(pause, Ordering::Relaxed);
            });
        }
        let stats = heap.stats();
        assert_eq!(stats.peak_heap_size, peak);
        assert_eq!(stats.collections, 4);
        assert_eq!((stats.total_pause, stats.longest_pause), (9.0, 5.0));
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
