//! Moving objects together, so that the memory between them can be used for objects
//! of other sizes.
//!
//! Collecting garbage frees slots, but a chunk only when all of its slots are free. So
//! a few objects can keep much memory from other uses. If a script would fail because
//! of that, this moves objects from the last chunks to free slots in others, and then
//! changes everything that refers to them. Nothing else ever moves an object.

use alloc::vec::Vec;

use super::{
    Arena, Bits, Class, Closure, Extra, Fiber, Foreign, Heap, Instance, InstanceBits, Instances,
    List, Map, Range, Str, Upvalue, BITS, CHUNK, GRAY_FRACTION, NO_CHUNK, WORDS,
};
use crate::fibers::State;
use crate::heap::Method;
use crate::loader::{Function, Program};
use crate::value::{Id, Kind, Value};

/// How many bytes [`Moved`] can always use, in all arenas together.
const MIN_TABLES: usize = 1 << 13;

/// Where the objects of an arena are that were in its last chunks.
struct Moved<T> {
    /// The first slot of those chunks.
    first: usize,
    /// The new places. Slots without an object have themselves.
    to: Vec<Id<T>>,
}

impl<T> Moved<T> {
    const NOTHING: Self = Self {
        first: usize::MAX,
        to: Vec::new(),
    };

    fn apply(&self, id: &mut Id<T>) {
        if let Some(index) = (id.index as usize).checked_sub(self.first) {
            *id = self.to[index];
        }
    }
}

impl<T: Default + Extra> Arena<T> {
    /// Empty as many chunks at the end as possible, with a table that needs at most
    /// `room` bytes.
    fn move_to_front(&mut self, room: &mut usize) -> Moved<T> {
        let table = CHUNK * size_of::<Id<T>>();
        let used = self.bits.iter().flat_map(|bits| bits.used);
        let used: usize = used.map(|used| used.count_ones() as usize).sum();
        let count = self.chunks.len();
        let keep = used
            .div_ceil(CHUNK)
            .max(count.saturating_sub(*room / table));
        let mut to = Vec::new();
        if keep >= count || to.try_reserve_exact((count - keep) * CHUNK).is_err() {
            return Moved::NOTHING;
        }
        *room -= (count - keep) * table;
        self.first_free = 0;
        for chunk in keep..count {
            let Bits { used, .. } = self.bits[chunk];
            for slot in 0..CHUNK {
                let is_used = used[slot / 64] & 1 << (slot % 64) != 0;
                to.push(if is_used {
                    let (free, place) = self.take_slot().expect("the chunks before have room");
                    debug_assert!(free < keep);
                    self.chunks[free][place] = core::mem::take(&mut self.chunks[chunk][slot]);
                    #[cfg(debug_assertions)]
                    next_generation(&mut self.generations[chunk][slot]);
                    self.id(free, place)
                } else {
                    self.id(chunk, slot)
                });
            }
            self.bits[chunk].used = [0; BITS];
        }
        self.first_free = 0;
        Moved {
            first: keep * CHUNK,
            to,
        }
    }

    fn for_each(&mut self, mut change: impl FnMut(&mut T)) {
        for (chunk, bits) in self.chunks.iter_mut().zip(&self.bits) {
            for (word, mut used) in bits.used.into_iter().enumerate() {
                while used != 0 {
                    change(&mut chunk[(word * 64 + used.trailing_zeros() as usize) % CHUNK]);
                    used &= used - 1;
                }
            }
        }
    }
}

#[cfg(debug_assertions)]
fn next_generation(generation: &mut u16) {
    *generation = (*generation + 1) & crate::value::GENERATION_MASK;
}

impl Instances {
    /// Move instances to the first chunks for their size. An empty slot that had one
    /// then contains its new place. So this needs no memory.
    fn move_to_front(&mut self) {
        let count = self.chunks.len();
        for first in 0..count {
            let stride = self.strides[first];
            if self.strides[..first].contains(&stride) {
                continue;
            }
            let (mut front, mut slot) = (first, 0);
            for back in (first..count).rev() {
                if self.strides[back] == stride && !self.is_empty(back) {
                    self.empty_into(back, usize::from(stride), (&mut front, &mut slot));
                }
            }
        }
    }

    /// Move instances from a chunk to free slots in chunks before it, from `front` and
    /// `slot` on.
    fn empty_into(&mut self, back: usize, stride: usize, (front, slot): (&mut usize, &mut usize)) {
        for group in 0..self.bits[back].used.len() {
            let mut used = self.bits[back].used[group];
            while used != 0 {
                let from = group * 64 + used.trailing_zeros() as usize;
                used &= used - 1;
                let to = loop {
                    if *front >= back {
                        return;
                    }
                    let is_right =
                        usize::from(self.strides[*front]) == stride && *slot < WORDS / stride;
                    if !is_right {
                        (*front, *slot) = (*front + 1, 0);
                        continue;
                    }
                    let word = *slot * stride;
                    *slot += 1;
                    if self.bits[*front].used[word / 64] & 1 << (word % 64) == 0 {
                        break word;
                    }
                };
                for word in 0..stride {
                    self.chunks[*front][to + word] = self.chunks[back][from + word];
                }
                self.bits[*front].used[to / 64] |= 1 << (to % 64);
                self.bits[back].used[group] &= !(1 << (from % 64));
                self.chunks[back][from] = (*front * WORDS + to) as u64;
                #[cfg(debug_assertions)]
                next_generation(&mut self.generations[back][from]);
            }
        }
    }

    /// Which chunks at the end should change places with empty ones before them. The
    /// table contains the new place of each chunk. Without memory for it, it is empty,
    /// and all stay.
    fn plan_swaps(&self) -> Vec<u32> {
        let count = self.chunks.len();
        let mut places = Vec::new();
        if places.try_reserve_exact(count).is_err() {
            return places;
        }
        places.extend(0..count as u32);
        let (mut empty, mut last) = (0, count);
        loop {
            while empty < last && !self.is_empty(empty) {
                empty += 1;
            }
            while empty < last && self.is_empty(last - 1) {
                last -= 1;
            }
            if empty >= last {
                return places;
            }
            places[last - 1] = empty as u32;
            empty += 1;
            last -= 1;
        }
    }

    fn swap(&mut self, places: &[u32]) {
        for (chunk, &place) in places.iter().enumerate() {
            let place = place as usize;
            if place != chunk {
                self.chunks.swap(chunk, place);
                self.bits.swap(chunk, place);
                self.strides.swap(chunk, place);
                #[cfg(debug_assertions)]
                self.generations.swap(chunk, place);
            }
        }
    }

    /// Make the lists of chunks with free slots again.
    fn list_chunks(&mut self) {
        self.empty = NO_CHUNK;
        for free in &mut self.free {
            free.next = NO_CHUNK;
        }
        for chunk in (0..self.chunks.len()).rev() {
            let stride = usize::from(self.strides[chunk]);
            let used = self.bits[chunk].used.iter().map(|used| used.count_ones());
            let list = match used.sum::<u32>() as usize {
                0 => &mut self.empty,
                used if used < WORDS / stride => &mut self.free[stride].next,
                _ => continue,
            };
            self.next[chunk] = core::mem::replace(list, chunk as u32);
        }
    }
}

/// The parts of [`Instances`] that say where each one is now.
struct MovedInstances<'a> {
    chunks: &'a [alloc::boxed::Box<[u64; WORDS]>],
    bits: &'a [InstanceBits],
    places: &'a [u32],
    #[cfg(debug_assertions)]
    generations: &'a [alloc::boxed::Box<[u16; WORDS]>],
}

struct Tables {
    strings: Moved<Str>,
    lists: Moved<List>,
    maps: Moved<Map>,
    ranges: Moved<Range>,
    closures: Moved<Closure>,
    upvalues: Moved<Upvalue>,
    classes: Moved<Class>,
    fibers: Moved<Fiber>,
    foreigns: Moved<Foreign>,
}

/// Changes references to objects that were moved. Each one must be changed once.
pub(crate) struct Moves<'a> {
    instances: MovedInstances<'a>,
    tables: &'a Tables,
}

impl Moves<'_> {
    fn instance(&self, id: &mut Id<Instance>) {
        let instances = &self.instances;
        let (mut chunk, mut word) = Instances::split(id.index as usize);
        if instances.bits[chunk].used[word / 64] & 1 << (word % 64) == 0 {
            (chunk, word) = Instances::split(instances.chunks[chunk][word] as usize);
        }
        let place = instances.places.get(chunk);
        let place = place.map_or(chunk, |&place| place as usize);
        *id = Id {
            index: (place * WORDS + word) as u32,
            #[cfg(debug_assertions)]
            generation: instances.generations[chunk][word],
            object: core::marker::PhantomData,
        };
    }

    pub(crate) fn value(&self, value: &mut Value) {
        macro_rules! change {
            ($table:ident) => {
                if let Some(mut id) = value.as_object() {
                    self.tables.$table.apply(&mut id);
                    *value = id.into();
                }
            };
        }
        match value.kind() {
            None => (),
            Some(Kind::Instance) => {
                if let Some(mut id) = value.as_object() {
                    self.instance(&mut id);
                    *value = id.into();
                }
            }
            Some(Kind::String) => change!(strings),
            Some(Kind::List) => change!(lists),
            Some(Kind::Map) => change!(maps),
            Some(Kind::Range) => change!(ranges),
            Some(Kind::Closure) => change!(closures),
            Some(Kind::Class) => change!(classes),
            Some(Kind::Fiber) => change!(fibers),
            Some(Kind::Foreign) => change!(foreigns),
        }
    }

    pub(crate) fn values<'v>(&self, values: impl IntoIterator<Item = &'v mut Value>) {
        for value in values {
            self.value(value);
        }
    }

    pub(crate) fn closure(&self, id: &mut Id<Closure>) {
        self.tables.closures.apply(id);
    }

    pub(crate) fn upvalue(&self, id: &mut Id<Upvalue>) {
        self.tables.upvalues.apply(id);
    }

    pub(crate) fn class(&self, id: &mut Id<Class>) {
        self.tables.classes.apply(id);
    }

    pub(crate) fn fiber(&self, id: &mut Id<Fiber>) {
        self.tables.fibers.apply(id);
    }
}

impl Heap {
    /// Move objects to free memory. Returns false if that did not help. This can be
    /// limited by the memory it needs itself, so repeating it can free more.
    ///
    /// It has to follow a collection, so that there is no garbage. `change_roots` has to
    /// change everything that refers to objects and is not in the heap or the code.
    #[cold]
    pub(crate) fn compact(
        &mut self,
        program: &mut Program,
        functions: &mut [Function],
        change_roots: impl FnOnce(&Moves<'_>),
    ) -> bool {
        let mut room = (self.memory / GRAY_FRACTION).max(MIN_TABLES);
        let tables = Tables {
            strings: self.strings.move_to_front(&mut room),
            lists: self.lists.move_to_front(&mut room),
            maps: self.maps.move_to_front(&mut room),
            ranges: self.ranges.move_to_front(&mut room),
            closures: self.closures.move_to_front(&mut room),
            upvalues: self.upvalues.move_to_front(&mut room),
            classes: self.classes.move_to_front(&mut room),
            fibers: self.fibers.move_to_front(&mut room),
            foreigns: self.foreigns.move_to_front(&mut room),
        };
        self.instances.move_to_front();
        let places = self.instances.plan_swaps();

        let mut chunks = core::mem::take(&mut self.instances.chunks);
        let bits = core::mem::take(&mut self.instances.bits);
        #[cfg(debug_assertions)]
        let generations = core::mem::take(&mut self.instances.generations);
        macro_rules! moves {
            () => {
                Moves {
                    instances: MovedInstances {
                        chunks: &chunks,
                        bits: &bits,
                        places: &places,
                        #[cfg(debug_assertions)]
                        generations: &generations,
                    },
                    tables: &tables,
                }
            };
        }

        let moves = moves!();
        change_roots(&moves);
        for function in functions.iter_mut().filter(|function| !function.is_free()) {
            function.change(program, &moves);
        }
        self.change_objects(&moves);
        for (chunk, bits) in bits.iter().enumerate() {
            let stride = usize::from(self.instances.strides[chunk]);
            for (group, mut used) in bits.used.into_iter().enumerate() {
                while used != 0 {
                    let word = group * 64 + used.trailing_zeros() as usize;
                    used &= used - 1;
                    let mut class = super::class_in_header(chunks[chunk][word]);
                    tables.classes.apply(&mut class);
                    chunks[chunk][word] = super::instance_header(class);
                    for field in word + 1..word + stride {
                        let mut value = Value::from_bits(chunks[chunk][field]);
                        moves!().value(&mut value);
                        chunks[chunk][field] = value.to_bits();
                    }
                }
            }
        }

        self.instances.chunks = chunks;
        self.instances.bits = bits;
        #[cfg(debug_assertions)]
        {
            self.instances.generations = generations;
        }
        self.instances.swap(&places);
        self.instances.list_chunks();
        let before = self.memory;
        self.remove_chunks(0);
        self.memory < before
    }

    /// Change what all objects but instances refer to.
    fn change_objects(&mut self, moves: &Moves<'_>) {
        self.lists.for_each(|list| moves.values(&mut list.items));
        self.maps.for_each(|map| {
            for entry in &mut map.entries {
                moves.values([&mut entry.key, &mut entry.value]);
            }
        });
        self.closures.for_each(|closure| {
            for upvalue in &mut closure.upvalues {
                moves.upvalue(upvalue);
            }
        });
        self.upvalues.for_each(|upvalue| match upvalue {
            Upvalue::Closed(value) => moves.value(value),
            Upvalue::Open { fiber, .. } => moves.fiber(fiber),
        });
        self.classes.for_each(|class| {
            moves.values([&mut class.name, &mut class.attributes]);
            let classes = [&mut class.superclass, &mut class.metaclass];
            for class in classes.into_iter().flatten() {
                moves.class(class);
            }
            for method in &mut class.methods {
                if let Method::Block(closure, _) = method {
                    moves.closure(closure);
                }
            }
        });
        self.fibers.for_each(|fiber| {
            if let Some(caller) = &mut fiber.caller {
                moves.fiber(caller);
            }
            moves.value(&mut fiber.error);
            moves.values(&mut fiber.stack);
            for upvalue in &mut fiber.open_upvalues {
                moves.upvalue(upvalue);
            }
            for frame in &mut fiber.frames {
                moves.closure(&mut frame.closure);
            }
            match &mut fiber.state {
                State::New(closure) => moves.closure(closure),
                State::Suspended(frame) | State::Waiting(frame) => {
                    moves.closure(&mut frame.closure);
                }
                State::Running | State::Finished => (),
            }
        });
        self.foreigns.for_each(|foreign| {
            if let Some(class) = &mut foreign.class {
                moves.class(class);
            }
        });
    }
}
