//! The objects of a VM, and the garbage collector.
//!
//! Memory grows by chunks of a fixed size, so that growing never copies what is
//! there. Indices are masked to the size of a chunk, which leaves the choice of
//! the chunk as the only bounds check.
//!
//! The collector marks and sweeps. It only runs when the interpreter calls
//! [`Heap::collect`], which it does between instructions. All values in use are
//! then in a place the interpreter knows. Allocating never collects.
//!
//! # Limits
//!
//! The heap counts all the memory that a script can make the VM use, and checks the
//! limit before it allocates. If there is too little left, the instruction fails
//! with a [`Shortage`]. The interpreter then collects garbage and runs it again, so
//! an instruction must not have changed anything by then.
//!
//! What is small or rare is only counted. If that exceeds the limit, the next
//! chance to collect garbage is used, and the script fails if that is not enough.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::any::Any;
use core::cell::Cell;
use core::ffi::c_char;
use core::hint::black_box;
use core::marker::PhantomData;

use crate::fibers::{Fiber, State, Switch};
use crate::host::MethodFn;
use crate::loader::{Function, Program};
use crate::value::{Id, Kind, Value};
use crate::vm::{FunctionId, Primitive, Raised, Stats};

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

/// The memory that objects used, in bytes.
#[derive(Default)]
struct Freed {
    /// In their slots, which stay part of the heap.
    slots: usize,
    /// Outside of them.
    extra: usize,
}

/// Append an item without growing the vector by much. Returns false if there is no
/// memory.
fn append<T>(items: &mut Vec<T>, item: T) -> bool {
    if items.len() == items.capacity() && items.try_reserve_exact((items.len() / 8).max(4)).is_err()
    {
        return false;
    }
    items.push(item);
    true
}

/// Give a vector that was much longer less memory, if there is some for the copy.
fn trim<T>(items: &mut Vec<T>) {
    if items.capacity() / 2 > items.len().max(4) {
        let mut smaller = Vec::new();
        if smaller.try_reserve_exact(items.len()).is_ok() {
            smaller.append(items);
            *items = smaller;
        }
    }
}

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

    /// The memory for a chunk and what belongs to it.
    const CHUNK_SIZE: usize = size_of::<[T; CHUNK]>()
        + size_of::<Bits>()
        + size_of::<usize>()
        + if cfg!(debug_assertions) {
            size_of::<[u16; CHUNK]>()
        } else {
            0
        };

    /// Take a free slot, if there is one.
    #[inline(always)]
    fn take_slot(&mut self) -> Option<(usize, usize)> {
        while let Some(bits) = self.bits.get_mut(self.first_free) {
            if let Some(word) = bits.used.iter().position(|&used| used != u64::MAX) {
                let bit = bits.used[word].trailing_ones() as usize;
                bits.used[word] |= 1 << bit;
                return Some((self.first_free, (word * 64 + bit) % CHUNK));
            }
            self.first_free += 1;
        }
        None
    }

    fn free_slots(&self) -> usize {
        let used = self.bits.iter().flat_map(|bits| bits.used);
        used.map(|used| used.count_zeros() as usize * size_of::<T>())
            .sum()
    }

    /// Returns false if there is no memory for another chunk.
    fn add_chunk(&mut self) -> bool {
        if self.chunks.len() >= u32::MAX as usize / CHUNK {
            return false;
        }
        #[cfg(debug_assertions)]
        if self.generations.len() == self.chunks.len() && !append(&mut self.generations, [0; CHUNK])
        {
            return false;
        }
        let Some(chunk) = boxed_array(T::default) else {
            return false;
        };
        if !append(&mut self.bits, Bits::default()) {
            return false;
        }
        if !append(&mut self.chunks, chunk) {
            self.bits.pop();
            return false;
        }
        true
    }

    /// Free the last chunk if it has no objects.
    fn remove_chunk(&mut self) -> bool {
        let is_empty = self.bits.last().is_some_and(|bits| bits.used == [0; BITS]);
        if is_empty {
            self.bits.pop();
            self.chunks.pop();
        }
        is_empty
    }

    fn is_marked(&self, id: Id<T>) -> bool {
        let (chunk, slot) = Self::split(id.index);
        self.bits[chunk].marked[slot / 64] & 1 << (slot % 64) != 0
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

    /// Free all objects that aren't marked.
    fn sweep(&mut self) -> Freed {
        let mut freed = Freed::default();
        for (chunk, bits) in self.bits.iter_mut().enumerate() {
            for word in 0..BITS {
                let mut dead = bits.used[word] & !bits.marked[word];
                bits.used[word] = bits.marked[word];
                bits.marked[word] = 0;
                freed.slots += dead.count_ones() as usize * size_of::<T>();
                if !core::mem::needs_drop::<T>() && cfg!(not(debug_assertions)) {
                    continue;
                }
                while dead != 0 {
                    let slot = (word * 64 + dead.trailing_zeros() as usize) % CHUNK;
                    dead &= dead - 1;
                    let object = core::mem::take(&mut self.chunks[chunk][slot]);
                    freed.extra += object.extra();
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

/// An array that is never on the stack, unlike with `Box::new`. `None` if there is
/// no memory for it.
fn boxed_array<T, const N: usize>(mut new: impl FnMut() -> T) -> Option<Box<[T; N]>> {
    let mut items = Vec::new();
    items.try_reserve_exact(N).ok()?;
    items.extend((0..N).map(|_| new()));
    items.into_boxed_slice().try_into().ok()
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

    /// The memory for a chunk and what belongs to it.
    const CHUNK_SIZE: usize = size_of::<[u64; WORDS]>()
        + size_of::<InstanceBits>()
        + 2 * size_of::<usize>()
        + if cfg!(debug_assertions) {
            size_of::<[u16; WORDS]>()
        } else {
            0
        };

    /// Create an instance of `stride` words, for which there must be a free slot.
    #[inline(always)]
    fn insert(&mut self, class: Id<Class>, stride: usize) -> Id<Instance> {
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

    /// Go to the next group with free slots of this size. Returns false if there is
    /// none until another chunk is added.
    #[inline(never)]
    fn find_free(&mut self, stride: usize) -> bool {
        let slots = WORDS / stride;
        let mut free = self.free[stride];
        while free.bits == 0 {
            let (mut chunk, word) = Self::split(free.base as usize);
            let mut group = word / 64 + 1;
            if group == GROUPS {
                if free.next == NO_CHUNK {
                    free.next = self.empty_chunk(stride);
                }
                if free.next == NO_CHUNK {
                    break;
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
        free.bits != 0
    }

    /// Take a chunk without instances, and use it for those of this size.
    fn empty_chunk(&mut self, stride: usize) -> u32 {
        let empty = self.empty;
        if empty != NO_CHUNK {
            let chunk = empty as usize;
            self.empty = core::mem::replace(&mut self.next[chunk], NO_CHUNK);
            self.strides[chunk] = stride as u16;
        }
        empty
    }

    /// Returns false if there is no memory for another chunk.
    fn add_chunk(&mut self) -> bool {
        let chunk = self.chunks.len();
        if chunk >= u32::MAX as usize / WORDS {
            return false;
        }
        #[cfg(debug_assertions)]
        if self.generations.len() == chunk {
            let Some(generations) = boxed_array(|| 0) else {
                return false;
            };
            if !append(&mut self.generations, generations) {
                return false;
            }
        }
        let Some(words) = boxed_array(|| 0) else {
            return false;
        };
        let bits = InstanceBits {
            used: [0; GROUPS],
            marked: [0; GROUPS],
        };
        let is_added = append(&mut self.bits, bits)
            && append(&mut self.strides, 1)
            && append(&mut self.next, self.empty)
            && append(&mut self.chunks, words);
        if is_added {
            self.empty = chunk as u32;
        } else {
            self.bits.truncate(chunk);
            self.strides.truncate(chunk);
            self.next.truncate(chunk);
        }
        is_added
    }

    /// The free memory for instances of `stride` words, in bytes.
    fn free_slots(&self, stride: usize) -> usize {
        (0..self.chunks.len())
            .filter(|&chunk| usize::from(self.strides[chunk]) == stride || self.is_empty(chunk))
            .map(|chunk| {
                let used = self.bits[chunk].used.iter().map(|used| used.count_ones());
                (WORDS / stride - used.sum::<u32>() as usize) * stride * size_of::<u64>()
            })
            .sum()
    }

    fn is_empty(&self, chunk: usize) -> bool {
        self.bits[chunk].used == [0; GROUPS]
    }

    /// Free the last chunk if it has no instances. Then the list of empty chunks has
    /// to be made again.
    fn remove_chunk(&mut self) -> bool {
        let Some(last) = self.chunks.len().checked_sub(1) else {
            return false;
        };
        let is_empty = self.is_empty(last);
        if is_empty {
            self.chunks.pop();
            self.bits.pop();
            self.strides.pop();
            self.next.pop();
        }
        is_empty
    }

    fn list_empty_chunks(&mut self) {
        self.empty = NO_CHUNK;
        for chunk in (0..self.chunks.len()).rev() {
            if self.is_empty(chunk) {
                self.next[chunk] = core::mem::replace(&mut self.empty, chunk as u32);
            }
        }
    }

    fn id(&self, chunk: usize, word: usize) -> Id<Instance> {
        Id {
            index: (chunk * WORDS + word) as u32,
            #[cfg(debug_assertions)]
            generation: self.generations[chunk][word],
            object: PhantomData,
        }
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

    fn sweep(&mut self) -> Freed {
        for free in &mut self.free {
            let (chunk, word) = Self::split(free.base as usize);
            if free.bits != 0 {
                self.bits[chunk].used[word / 64] &= !free.bits;
            }
            *free = FreeSlots::NONE;
        }
        self.empty = NO_CHUNK;
        let mut slots = 0;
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
            slots += dead * stride * size_of::<u64>();
            let list = if live == 0 {
                &mut self.empty
            } else if live < WORDS / stride {
                &mut self.free[stride].next
            } else {
                continue;
            };
            self.next[chunk] = core::mem::replace(list, chunk as u32);
        }
        Freed { slots, extra: 0 }
    }
}

/// The size of `Heap::gray` that is always possible.
const MIN_GRAY: usize = 512;
/// `Heap::gray` uses at most this part of the size of the heap.
const GRAY_FRACTION: usize = 32;
/// What Rust code creates can exceed the limit by this part of it.
const HOST_FRACTION: usize = 8;
/// If less than this part of the memory is free after a collection, the script fails.
const MIN_FREE_FRACTION: usize = 64;
/// How many items of a list or map are marked at once. If there are more, the rest
/// follows after what these refer to, so that `Heap::gray` stays small.
const PART: usize = 256;

/// Whether the allocator can provide this many bytes, as one block or `in_parts`.
fn is_available(bytes: usize, in_parts: bool) -> bool {
    const PART: usize = 1 << 14;
    /// Trying small blocks uses their memory, unlike a large one. So with more than
    /// this, only one block counts.
    const MAX_IN_PARTS: usize = 1 << 26;
    let allocate = |bytes| {
        let mut block = Vec::<u8>::new();
        let result = block.try_reserve_exact(bytes);
        // Otherwise the compiler may remove the allocation.
        result.is_ok().then(|| black_box(block))
    };
    if allocate(bytes).is_some() {
        return true;
    }
    let count = bytes.div_ceil(PART);
    let mut parts = Vec::new();
    in_parts
        && bytes <= MAX_IN_PARTS
        && parts.try_reserve_exact(count).is_ok()
        && (0..count).all(|_| {
            parts.push(allocate(PART));
            parts.last().is_some_and(Option::is_some)
        })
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
    /// The most memory to use.
    pub(crate) max: usize,
}

/// Why an instruction can't get the memory it needs.
#[derive(Clone, Copy)]
pub(crate) struct Shortage {
    /// How much it needs, in bytes.
    bytes: usize,
    /// Whether small blocks are enough.
    in_parts: bool,
    /// Whether it is for the stack.
    pub(crate) is_stack: bool,
    /// If a slot is missing, how many bytes of slots are free that can be used.
    free_slots: Option<fn(&Heap, stride: usize) -> usize>,
    /// The size of the instance, if that is what needs a slot.
    stride: usize,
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
    /// Marked objects whose references are not marked yet. The other fields also
    /// belong to marking.
    gray: Vec<Value>,
    /// Lists and maps with many items, and the first one that is not marked yet.
    wide: Vec<(Value, usize)>,
    /// Marked objects are missing in `gray` or `wide` because those were full.
    is_incomplete: bool,
    /// Which functions are marked, one bit each.
    function_marks: Vec<u64>,
    /// Like `gray`. Has room for all functions.
    gray_functions: Vec<FunctionId>,
    /// Bytes in use by objects, stacks and code. Decides when to collect.
    size: usize,
    /// Like `size`, but with the free slots. This is what is limited.
    memory: usize,
    /// The largest that `memory` was before it last shrank.
    peak: usize,
    /// Set when an instruction failed because of it.
    shortage: Option<Shortage>,
    /// The size at which to collect next.
    threshold: usize,
    limits: Limits,
    collections: usize,
    /// Returns the time in seconds. Collections are only timed if it is there.
    clock: Option<fn() -> f64>,
    total_pause: f64,
    longest_pause: f64,
    #[cfg(test)]
    pub(crate) stress: stress::Stress,
}

/// Accessors for the objects of a type.
macro_rules! objects {
    ($($arena:ident: $type:ident, $(#[$only:meta])? $new:ident, $try_new:ident, $get:ident $(, $get_mut:ident)?;)*) => {
        $(
            /// This can exceed the limit.
            $(#[$only])?
            #[inline]
            pub(crate) fn $new(&mut self, object: $type) -> Id<$type> {
                let slot = match self.$arena.take_slot() {
                    Some(slot) => slot,
                    None => {
                        assert!(self.$arena.add_chunk(), "out of memory");
                        self.memory += Arena::<$type>::CHUNK_SIZE;
                        self.$arena.take_slot().expect("it was added")
                    }
                };
                let extra = object.extra();
                self.size += size_of::<$type>();
                self.count(extra);
                self.$arena.chunks[slot.0][slot.1] = object;
                self.$arena.id(slot.0, slot.1)
            }

            /// Fails if there is no memory for the slot. What the object uses outside
            /// of it is only counted.
            #[inline]
            pub(crate) fn $try_new(&mut self, object: $type) -> Result<Id<$type>, Raised> {
                let slot = match self.$arena.take_slot() {
                    Some(slot) => slot,
                    None => {
                        self.add_chunk(
                            |heap| heap.$arena.add_chunk(),
                            (|heap, _| heap.$arena.free_slots(), 0),
                            Arena::<$type>::CHUNK_SIZE + object.extra(),
                            Arena::<$type>::CHUNK_SIZE,
                        )?;
                        self.$arena.take_slot().expect("it was added")
                    }
                };
                let extra = object.extra();
                self.size += size_of::<$type>() + extra;
                self.memory += extra;
                self.$arena.chunks[slot.0][slot.1] = object;
                Ok(self.$arena.id(slot.0, slot.1))
            }

            #[inline(always)]
            pub(crate) fn $get(&self, id: Id<$type>) -> &$type {
                self.$arena.get(id)
            }

            $(
                /// Changing how much memory the object uses must be reported to
                /// [`Heap::resized`].
                #[inline(always)]
                pub(crate) fn $get_mut(&mut self, id: Id<$type>) -> &mut $type {
                    self.$arena.get_mut(id)
                }
            )?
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
            wide: Vec::new(),
            is_incomplete: false,
            function_marks: Vec::new(),
            gray_functions: Vec::new(),
            size: 0,
            memory: 0,
            shortage: None,
            peak: 0,
            threshold: limits.initial.min(limits.max / 2),
            limits,
            collections: 0,
            clock: None,
            total_pause: 0.0,
            longest_pause: 0.0,
            #[cfg(test)]
            stress: stress::Stress::default(),
        }
    }

    objects! {
        strings: Str, new_str, try_new_str, str;
        lists: List, #[cfg(test)] new_list, try_new_list, list, list_mut;
        maps: Map, #[cfg(test)] new_map, try_new_map, map, map_mut;
        ranges: Range, #[cfg(test)] new_range, try_new_range, range;
        closures: Closure, new_closure, try_new_closure, closure, closure_mut;
        upvalues: Upvalue, #[cfg(test)] new_upvalue, try_new_upvalue, upvalue, upvalue_mut;
        classes: Class, new_class, try_new_class, class, class_mut;
        fibers: Fiber, new_fiber, try_new_fiber, fiber, fiber_mut;
        foreigns: Foreign, #[cfg(test)] new_foreign, try_new_foreign, foreign;
    }

    /// A string value with these bytes, which don't have to be valid UTF-8. This can
    /// exceed the limit.
    pub(crate) fn string(&mut self, bytes: &[u8]) -> Value {
        self.new_str(Str::new(bytes.into())).into()
    }

    /// A string value with these bytes.
    pub(crate) fn try_string(&mut self, bytes: &[u8]) -> Result<Value, Raised> {
        let mut copy = self.with_capacity(bytes.len())?;
        copy.extend_from_slice(bytes);
        Ok(self.try_new_str(Str::new(copy.into()))?.into())
    }

    /// The fields are `null`. This can exceed the limit.
    #[cfg(test)]
    pub(crate) fn new_instance(&mut self, class: Id<Class>, num_fields: u8) -> Id<Instance> {
        let instance = self.try_new_instance(class, num_fields);
        instance.expect("there is enough memory")
    }

    /// The fields are `null`.
    #[inline]
    pub(crate) fn try_new_instance(
        &mut self,
        class: Id<Class>,
        num_fields: u8,
    ) -> Result<Id<Instance>, Raised> {
        let stride = usize::from(num_fields) + 1;
        if self.instances.free[stride].bits == 0 {
            self.find_free(stride)?;
        }
        self.size += stride * size_of::<u64>();
        Ok(self.instances.insert(class, stride))
    }

    #[inline(never)]
    fn find_free(&mut self, stride: usize) -> Result<(), Raised> {
        while !self.instances.find_free(stride) {
            let size = Instances::CHUNK_SIZE;
            self.add_chunk(
                |heap| heap.instances.add_chunk(),
                (|heap, stride| heap.instances.free_slots(stride), stride),
                size,
                size,
            )?;
        }
        Ok(())
    }

    /// Add a chunk of `size` bytes, if `needed` bytes are available.
    #[cold]
    #[inline(never)]
    fn add_chunk(
        &mut self,
        add: fn(&mut Self) -> bool,
        (free_slots, stride): (fn(&Self, usize) -> usize, usize),
        needed: usize,
        size: usize,
    ) -> Result<(), Raised> {
        if self.has_room(needed) && add(self) {
            self.memory += size;
            return Ok(());
        }
        self.shortage = Some(Shortage {
            bytes: needed,
            in_parts: false,
            is_stack: false,
            free_slots: Some(free_slots),
            stride,
        });
        Err(Raised)
    }

    // ── Memory ─────────────────────────────────────────────────────────

    /// Check that this many bytes more may be used.
    #[inline(always)]
    pub(crate) fn check(&mut self, bytes: usize) -> Result<(), Raised> {
        if self.has_room(bytes) {
            Ok(())
        } else {
            self.short_of(bytes)
        }
    }

    #[inline(always)]
    fn has_room(&self, bytes: usize) -> bool {
        #[cfg(test)]
        if self.stress.is_failure(bytes) {
            return false;
        }
        bytes <= self.limits.max.saturating_sub(self.memory)
    }

    #[cold]
    #[inline(never)]
    fn short_of<T>(&mut self, bytes: usize) -> Result<T, Raised> {
        self.shortage = Some(Shortage {
            bytes,
            in_parts: false,
            is_stack: false,
            free_slots: None,
            stride: 0,
        });
        Err(Raised)
    }

    /// Make an instruction fail that has to run again after a collection. If there
    /// already is a shortage, that has to be over then.
    pub(crate) fn fail_until_collected(&mut self) -> Raised {
        if self.shortage.is_none() {
            let _: Result<(), Raised> = self.short_of(0);
        }
        Raised
    }

    /// Say that the last shortage was for the stack.
    pub(crate) fn is_for_stack(&mut self) {
        if let Some(shortage) = &mut self.shortage {
            shortage.is_stack = true;
        }
    }

    /// Why the last instruction failed, if that was because of too little memory.
    pub(crate) fn take_shortage(&mut self) -> Option<Shortage> {
        self.shortage.take()
    }

    /// Whether an instruction failed because of too little memory.
    #[cfg(any(feature = "budget", test))]
    pub(crate) fn has_shortage(&self) -> bool {
        self.shortage.is_some()
    }

    /// Whether what failed can work now, after a collection. And not only that, but
    /// also what follows, as it would take forever to collect again and again.
    pub(crate) fn is_over(&self, shortage: Shortage) -> bool {
        let min_free = self.size / MIN_FREE_FRACTION;
        let bytes = shortage.bytes.max(min_free);
        let free_slots = shortage.free_slots;
        free_slots.is_some_and(|count| count(self, shortage.stride) >= bytes)
            || self.has_room(bytes)
                && is_available(shortage.bytes, shortage.in_parts)
                && is_available(min_free, true)
    }

    /// Check that this many bytes may be used, and that there is as much memory. This
    /// is for what then allocates it in small parts without checking that.
    pub(crate) fn check_available(&mut self, bytes: usize) -> Result<(), Raised> {
        self.check(bytes)?;
        if is_available(bytes, true) {
            return Ok(());
        }
        let result = self.short_of(bytes);
        if let Some(shortage) = &mut self.shortage {
            shortage.in_parts = true;
        }
        result
    }

    /// The most memory that slots for a class, its metaclass and a string can need.
    pub(crate) fn chunks_for_class(&self) -> usize {
        let has_slots = self.classes.free_slots() >= 2 * size_of::<Class>();
        let classes = if has_slots {
            0
        } else {
            Arena::<Class>::CHUNK_SIZE
        };
        classes + Arena::<Str>::CHUNK_SIZE
    }

    /// The most memory that slots for so many strings and a list can need.
    #[cfg(feature = "meta")]
    pub(crate) fn chunks_for_strings(count: usize) -> usize {
        let chunks = count.div_ceil(CHUNK);
        chunks * Arena::<Str>::CHUNK_SIZE + Arena::<List>::CHUNK_SIZE
    }

    /// Let `limits.max` be larger for what Rust code creates. Unlike a script, it can't
    /// be repeated after a collection.
    pub(crate) fn extend_max(&mut self) -> usize {
        #[cfg(test)]
        self.stress.pause(true);
        let max = self.limits.max;
        self.limits.max = max.saturating_add(max / HOST_FRACTION);
        max
    }

    pub(crate) fn for_each_class(&self, mut visit: impl FnMut(&Class)) {
        for (chunk, bits) in self.classes.chunks.iter().zip(&self.classes.bits) {
            for (slot, class) in chunk.iter().enumerate() {
                if bits.used[slot / 64] & 1 << (slot % 64) != 0 {
                    visit(class);
                }
            }
        }
    }

    /// Change the limit.
    pub(crate) fn set_max(&mut self, max: usize) {
        #[cfg(test)]
        self.stress.pause(false);
        self.limits.max = max;
        self.threshold = self.threshold.min(self.halfway_to_max());
        self.count(0);
    }

    /// An empty vector with room for `count` items. Its memory is counted when it
    /// becomes part of an object.
    #[inline]
    pub(crate) fn with_capacity<T>(&mut self, count: usize) -> Result<Vec<T>, Raised> {
        let bytes = count.saturating_mul(size_of::<T>());
        self.check(bytes)?;
        let mut items = Vec::new();
        if items.try_reserve_exact(count).is_err() {
            return self.short_of(bytes);
        }
        Ok(items)
    }

    /// Give a vector, whose memory is counted, room for `capacity` items. While it
    /// grows, the old memory can still be in use.
    #[cold]
    #[inline(never)]
    pub(crate) fn reserve<T>(&mut self, items: &mut Vec<T>, capacity: usize) -> Result<(), Raised> {
        let before = items.capacity();
        if capacity <= before {
            return Ok(());
        }
        let bytes = capacity.saturating_mul(size_of::<T>());
        self.check(bytes)?;
        if items.try_reserve_exact(capacity - items.len()).is_err() {
            return self.short_of(bytes);
        }
        self.resized(before * size_of::<T>(), items.capacity() * size_of::<T>());
        Ok(())
    }

    /// Give a vector, whose memory is counted, less memory, but room for `capacity`
    /// items. This needs the new memory first. If there is none, nothing changes.
    pub(crate) fn shrink<T>(&mut self, items: &mut Vec<T>, capacity: usize) {
        let capacity = capacity.max(items.len());
        let before = items.capacity();
        if capacity >= before || !self.has_room(capacity * size_of::<T>()) {
            return;
        }
        let mut smaller = Vec::new();
        if smaller.try_reserve_exact(capacity).is_ok() {
            smaller.append(items);
            *items = smaller;
            self.resized(before * size_of::<T>(), items.capacity() * size_of::<T>());
        }
    }

    /// Like [`Heap::reserve`], for memory that does not decide when to collect garbage
    /// until something uses it.
    pub(crate) fn reserve_spare<T>(
        &mut self,
        items: &mut Vec<T>,
        capacity: usize,
    ) -> Result<(), Raised> {
        let size = self.size;
        let result = self.reserve(items, capacity);
        self.size = size;
        result
    }

    /// Give a vector from [`Heap::reserve_spare`] less memory.
    pub(crate) fn shrink_spare<T>(&mut self, items: &mut Vec<T>) {
        let size = self.size;
        self.shrink(items, items.len() * 2);
        self.size = size;
    }

    /// Free a vector whose memory is counted.
    pub(crate) fn free<T>(&mut self, items: &mut Vec<T>) {
        self.resized(items.capacity() * size_of::<T>(), 0);
        *items = Vec::new();
    }

    /// Count more memory, even if that exceeds the limit.
    #[inline(always)]
    fn count(&mut self, bytes: usize) {
        self.size += bytes;
        self.memory += bytes;
        if self.memory > self.limits.max {
            self.collect_soon();
        }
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

    /// Append to a list.
    #[inline(always)]
    pub(crate) fn push(&mut self, list: Id<List>, value: Value) -> Result<(), Raised> {
        let items = &mut self.lists.get_mut(list).items;
        if items.len() < items.capacity() {
            items.push(value);
            return Ok(());
        }
        self.grow(list)?;
        self.lists.get_mut(list).items.push(value);
        Ok(())
    }

    /// Make room for more items in a full list.
    #[cold]
    #[inline(never)]
    pub(crate) fn grow(&mut self, list: Id<List>) -> Result<(), Raised> {
        let mut items = core::mem::take(&mut self.lists.get_mut(list).items);
        let capacity = items.len() + items.len().max(4);
        let result = self.reserve(&mut items, capacity);
        self.lists.get_mut(list).items = items;
        result
    }

    /// Report that something changed how much memory it uses.
    pub(crate) fn resized(&mut self, before: usize, after: usize) {
        if after < before {
            self.peak = self.peak.max(self.memory);
            self.size = self.size.saturating_sub(before - after);
            self.memory = self.memory.saturating_sub(before - after);
        } else {
            self.count(after - before);
        }
    }

    /// Bytes in use, including garbage.
    pub(crate) fn size(&self) -> usize {
        self.size
    }

    /// Bytes in use, including garbage and free slots.
    #[cfg(test)]
    pub(crate) fn memory(&self) -> usize {
        self.memory
    }

    /// Whether more is in use than there should be, or almost.
    pub(crate) fn is_too_large(&self) -> bool {
        let max = self.limits.max;
        self.memory > max || self.size > max - max / MIN_FREE_FRACTION
    }

    /// Time collections with a function that returns the time in seconds.
    pub(crate) fn time_collections(&mut self, clock: fn() -> f64) {
        self.clock = Some(clock);
    }

    pub(crate) fn stats(&self) -> Stats {
        Stats {
            peak_heap_size: self.peak.max(self.memory),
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

    /// Collect garbage in a heap without code.
    #[cfg(test)]
    pub(crate) fn collect(&mut self, mark_roots: impl FnOnce(&mut Self)) {
        let (mut program, mut functions) = (Program::default(), Vec::new());
        self.collect_with_code(&mut program, &mut functions, false, mark_roots);
    }

    /// Collect garbage. `mark_roots` has to call [`Heap::mark`] with everything
    /// that is in use. If `is_urgent`, also free the memory that the script
    /// would probably soon need again.
    pub(crate) fn collect_with_code(
        &mut self,
        program: &mut Program,
        functions: &mut [Function],
        is_urgent: bool,
        mark_roots: impl FnOnce(&mut Self),
    ) {
        let start = self.clock.map(|clock| clock());
        self.peak = self.peak.max(self.memory);
        self.collections += 1;
        mark_roots(self);
        // Taken out, so that marking can change the rest of the heap.
        let chunks = core::mem::take(&mut self.instances.chunks);
        self.trace_all(&chunks, program, functions);
        while core::mem::take(&mut self.is_incomplete) {
            self.trace_again(&chunks, program, functions);
        }
        self.instances.chunks = chunks;
        if self.gray.capacity() > MIN_GRAY {
            self.gray = Vec::new();
        }
        self.wide = Vec::new();
        self.sweep_functions(program, functions);
        for freed in [
            self.instances.sweep(),
            self.strings.sweep(),
            self.lists.sweep(),
            self.maps.sweep(),
            self.ranges.sweep(),
            self.closures.sweep(),
            self.upvalues.sweep(),
            self.classes.sweep(),
            self.fibers.sweep(),
            self.foreigns.sweep(),
        ] {
            self.size = self.size.saturating_sub(freed.slots + freed.extra);
            self.memory = self.memory.saturating_sub(freed.extra);
        }
        let growth = (self.size / 100).saturating_mul(self.limits.growth);
        self.threshold = self
            .size
            .saturating_add(growth)
            .max(self.limits.min)
            .min(self.halfway_to_max());
        let wanted = self.threshold.saturating_add(self.threshold / 8);
        self.remove_chunks(if is_urgent {
            0
        } else {
            wanted.min(self.limits.max)
        });
        if let (Some(clock), Some(start)) = (self.clock, start) {
            let pause = clock() - start;
            self.total_pause += pause;
            self.longest_pause = self.longest_pause.max(pause);
        }
    }

    /// The latest that it makes sense to collect. Memory is freed only from the end of
    /// each arena, so if garbage filled all of it, the few objects between could keep
    /// most from being used for something else.
    fn halfway_to_max(&self) -> usize {
        self.size + self.limits.max.saturating_sub(self.size) / 2
    }

    /// Free empty chunks at the end while more than `wanted` bytes are in use.
    fn remove_chunks(&mut self, wanted: usize) {
        macro_rules! remove {
            ($($arena:ident: $type:ident,)*) => {
                $(
                    while self.memory > wanted && self.$arena.remove_chunk() {
                        self.memory = self.memory.saturating_sub(Arena::<$type>::CHUNK_SIZE);
                    }
                    trim(&mut self.$arena.chunks);
                    trim(&mut self.$arena.bits);
                )*
            };
        }
        remove! {
            strings: Str,
            lists: List,
            maps: Map,
            ranges: Range,
            closures: Closure,
            upvalues: Upvalue,
            classes: Class,
            fibers: Fiber,
            foreigns: Foreign,
        }
        let before = self.instances.chunks.len();
        while self.memory > wanted && self.instances.remove_chunk() {
            self.memory = self.memory.saturating_sub(Instances::CHUNK_SIZE);
        }
        if self.instances.chunks.len() < before {
            self.instances.list_empty_chunks();
            trim(&mut self.instances.chunks);
            trim(&mut self.instances.bits);
            trim(&mut self.instances.strides);
            trim(&mut self.instances.next);
        }
    }

    // ── Functions ──────────────────────────────────────────────────────

    /// Make room for marking this many functions.
    pub(crate) fn reserve_functions(&mut self, count: usize) -> Result<(), Raised> {
        let mut gray = core::mem::take(&mut self.gray_functions);
        let mut marks = core::mem::take(&mut self.function_marks);
        let result = self
            .reserve_spare(&mut gray, count)
            .and_then(|()| self.reserve_spare(&mut marks, count.div_ceil(64)));
        marks.resize(marks.capacity(), 0);
        self.gray_functions = gray;
        self.function_marks = marks;
        result
    }

    /// Count a function whose slot and code are already counted as memory.
    pub(crate) fn function_added(&mut self, function: &Function) {
        self.size += function.size() - function.extra();
        self.count(function.extra());
    }

    fn mark_function(&mut self, id: FunctionId) {
        let (word, bit) = (id.0 as usize / 64, 1 << (id.0 % 64));
        // Tests have closures without functions.
        let Some(marks) = self.function_marks.get_mut(word) else {
            return;
        };
        if *marks & bit == 0 {
            *marks |= bit;
            self.gray_functions.push(id);
        }
    }

    /// Free all functions that aren't marked.
    fn sweep_functions(&mut self, program: &mut Program, functions: &mut [Function]) {
        let marks = core::mem::take(&mut self.function_marks);
        let is_marked = |id: FunctionId| marks[id.0 as usize / 64] & 1 << (id.0 % 64) != 0;
        for (number, function) in functions.iter_mut().enumerate() {
            if function.is_free() {
                continue;
            }
            if is_marked(FunctionId(number as u32)) {
                function.forget_unused(program, is_marked, |class| self.classes.is_marked(class));
            } else {
                self.size = self.size.saturating_sub(function.size());
                self.memory = self.memory.saturating_sub(function.extra());
                *function = Function::default();
                program.has_garbage = true;
            }
        }
        self.function_marks = marks;
        self.function_marks.fill(0);
    }

    // ── Marking ────────────────────────────────────────────────────────

    /// Mark everything that the gray objects refer to.
    fn trace_all(
        &mut self,
        instances: &[Box<[u64; WORDS]>],
        program: &Program,
        functions: &[Function],
    ) {
        loop {
            while let Some(value) = self.gray.pop() {
                self.trace(value, instances);
            }
            if let Some(id) = self.gray_functions.pop() {
                let function = &functions[id.0 as usize];
                for child in function.children(program) {
                    self.mark_function(child);
                }
                for constant in function.constants(program) {
                    self.mark(constant);
                }
            } else if let Some((value, start)) = self.wide.pop() {
                self.trace_part(value, start);
            } else {
                break;
            }
        }
    }

    /// Trace all marked objects again. This is slow, but needs little memory.
    #[cold]
    fn trace_again(
        &mut self,
        instances: &[Box<[u64; WORDS]>],
        program: &Program,
        functions: &[Function],
    ) {
        macro_rules! trace {
            ($($arena:ident,)*) => {
                $(
                    for chunk in 0..self.$arena.bits.len() {
                        let marked = self.$arena.bits[chunk].marked;
                        for slot in 0..marked.len() * 64 {
                            if marked[slot / 64] & 1 << (slot % 64) != 0 {
                                self.trace(self.$arena.id(chunk, slot).into(), instances);
                                self.trace_all(instances, program, functions);
                            }
                        }
                    }
                )*
            };
        }
        trace! { instances, lists, maps, closures, classes, fibers, foreigns, }
    }

    /// Add to `gray`, or note that it is missing there. Limited, because a collection
    /// often happens when there is little memory left.
    #[cold]
    #[inline(never)]
    fn grow_gray(&mut self) -> bool {
        let max = MIN_GRAY.max(self.size / GRAY_FRACTION / size_of::<Value>());
        let capacity = (self.gray.capacity() * 2).max(MIN_GRAY).min(max);
        let additional = capacity.saturating_sub(self.gray.len());
        if additional == 0 || self.gray.try_reserve_exact(additional).is_err() {
            self.is_incomplete = true;
            return false;
        }
        true
    }

    /// Mark some items of a list or map, from `start` on.
    fn trace_part(&mut self, value: Value, start: usize) {
        let end = start + PART;
        let mut is_last = true;
        if let Some(id) = value.as_object::<List>() {
            let items = core::mem::take(&mut self.list_mut(id).items);
            is_last = end >= items.len();
            for &item in &items[start..end.min(items.len())] {
                self.mark(item);
            }
            self.list_mut(id).items = items;
        } else if let Some(id) = value.as_object::<Map>() {
            let entries = core::mem::take(&mut self.map_mut(id).entries);
            is_last = end >= entries.len();
            for entry in &entries[start..end.min(entries.len())] {
                self.mark(entry.key);
                self.mark(entry.value);
            }
            self.map_mut(id).entries = entries;
        }
        if !is_last && !append(&mut self.wide, (value, end)) {
            self.is_incomplete = true;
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
            if self.gray.len() == self.gray.capacity() && !self.grow_gray() {
                return;
            }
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
        } else if matches!(value.kind(), Some(Kind::List | Kind::Map)) {
            self.trace_part(value, 0);
        } else if let Some(id) = value.as_object::<Closure>() {
            self.mark_function(self.closure(id).function);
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
            // The first one marked is the last one traced. Other fibers come first, as
            // these can be long chains, and the rest would wait in `gray` meanwhile.
            if let Some(caller) = fiber.caller {
                self.mark(caller.into());
            }
            // No slot may ever refer to an object that was collected.
            let (used, unused) = fiber.split_stack();
            unused.fill(Value::NULL);
            for &value in used.iter().rev() {
                self.mark(value);
            }
            self.mark(fiber.error);
            for &upvalue in &fiber.open_upvalues {
                self.mark_upvalue(upvalue);
            }
            for frame in &fiber.frames {
                self.mark(frame.closure.into());
            }
            match fiber.state {
                State::New(closure) => self.mark(closure.into()),
                State::Suspended(frame) | State::Waiting(frame) => {
                    self.mark(frame.closure.into());
                }
                State::Running | State::Finished => (),
            }
            // A fiber can wait after much deeper calls than those it is in now.
            let size = fiber.size_after_shrinking();
            if size < fiber.stack.len() {
                fiber.stack.truncate(size);
                self.shrink(&mut fiber.stack, size);
            }
            *self.fiber_mut(id) = fiber;
        } else if let Some(id) = value.as_object::<Foreign>() {
            if let Some(class) = self.foreign(id).class {
                self.mark(class.into());
            }
        }
    }
}

mod compact;
pub(crate) use compact::Moves;
#[cfg(test)]
mod measure;
#[cfg(test)]
mod model;
#[cfg(test)]
pub(crate) mod stress;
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
        heap.push(list, last).unwrap();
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

    /// Each node waits to be traced until all after it are, which is more than
    /// `Heap::gray` can take.
    #[test]
    fn long_chains_survive() {
        let mut heap = heap();
        let class = heap.new_class(Class::default());
        let mut last = Value::NULL;
        for _ in 0..20_000 {
            let node = heap.new_instance(class, 2);
            heap.set_field(node, 0, last);
            let list = heap.new_list(List::default());
            heap.push(list, class.into()).unwrap();
            heap.set_field(node, 1, list.into());
            last = node.into();
        }
        let size = heap.size();
        for _ in 0..2 {
            heap.collect(|heap| heap.mark(last));
            assert_eq!(heap.size(), size);
            assert!(heap.gray.capacity() <= MIN_GRAY);
        }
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
        let chunks = 4 * Arena::<Str>::CHUNK_SIZE + 2 * Instances::CHUNK_SIZE;
        assert!(heap.stats().peak_heap_size < chunks + 100_000);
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
        assert!(heap.stats().peak_heap_size < 14 * Instances::CHUNK_SIZE);
    }

    #[test]
    fn statistics_cover_all_collections() {
        use core::sync::atomic::{AtomicU32, Ordering};
        static SECONDS: AtomicU32 = AtomicU32::new(0);

        let mut heap = heap();
        heap.string(&[0; 1000]);
        let peak = heap.memory();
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
