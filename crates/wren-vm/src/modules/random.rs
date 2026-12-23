//! The module `random`.

use alloc::rc::Rc;
use core::cell::{RefCell, RefMut};

use crate::heap::{Class, Foreign};
use crate::modules::{BuiltIn, ALLOCATE};
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(super) const MODULE: BuiltIn = BuiltIn {
    name: "random",
    source: include_str!("random.wren"),
    find_foreign: |class, is_static, signature| match (class, is_static, signature) {
        ("Random", true, ALLOCATE) => Some(allocate),
        ("Random", false, "seed_()") => Some(seed_from_clock),
        ("Random", false, "seed_(_)") => Some(seed_from_number),
        ("Random", false, "seed_(_,_,_,_,_,_,_,_,_,_,_,_,_,_,_,_)") => Some(seed_from_state),
        ("Random", false, "float()") => Some(float),
        ("Random", false, "int()") => Some(int),
        _ => None,
    },
};

/// The generator WELL512a.
#[derive(Default)]
struct Well512 {
    state: [u32; 16],
    index: usize,
}

impl Well512 {
    /// The next number, as calculated by
    /// <http://www.lomont.org/Math/Papers/2008/Lomont_PRNG_2008.pdf>.
    fn next(&mut self) -> u32 {
        let Self { state, index } = self;
        let mut a = state[*index];
        let mut c = state[(*index + 13) & 15];
        let b = a ^ c ^ (a << 16) ^ (c << 15);
        c = state[(*index + 9) & 15];
        c ^= c >> 11;
        a = b ^ c;
        state[*index] = a;
        let d = a ^ ((a << 5) & 0xda44_2d24);
        *index = (*index + 15) & 15;
        a = state[*index];
        state[*index] = a ^ b ^ d ^ (a << 2) ^ (b << 18) ^ (c << 28);
        state[*index]
    }
}

/// The first 16 numbers of C's `rand` after `srand(seed)`. Every C library has its
/// own; this is glibc's.
fn c_random(seed: u32) -> [u32; 16] {
    const SIZE: usize = 31;
    let mut state = [0; SIZE];
    let mut word = seed.max(1) as i32;
    for slot in &mut state {
        *slot = word as u32;
        word = 16807 * (word % 127_773) - 2836 * (word / 127_773);
        if word < 0 {
            word += i32::MAX;
        }
    }
    let mut position = 0;
    let mut next = || {
        let sum = state[position].wrapping_add(state[(position + 3) % SIZE]);
        state[(position + 3) % SIZE] = sum;
        position = (position + 1) % SIZE;
        sum >> 1
    };
    for _ in 0..10 * SIZE {
        next();
    }
    core::array::from_fn(|_| next())
}

/// A number as C converts it to `uint32_t` on most 64-bit processors.
fn to_u32(number: f64) -> u32 {
    const TOO_LARGE: f64 = 9_223_372_036_854_775_808.0;
    if number >= TOO_LARGE {
        return 0;
    }
    number as i64 as u32
}

fn allocate(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let Some(class) = args[0].as_object::<Class>() else {
        return vm.raise("Receiver must be a class.");
    };
    let object = Foreign {
        class: Some(class),
        data: Some(Rc::new(RefCell::new(Well512::default()))),
    };
    vm.heap.check(size_of::<Well512>())?;
    Ok(vm.heap.try_new_foreign(object)?.into())
}

fn generator(vm: &mut Vm, this: Value) -> Result<RefMut<'_, Well512>, Raised> {
    if vm.foreign_cell::<Well512>(this).is_none() {
        return vm.raise("Receiver must be a Random.");
    }
    let cell = vm.foreign_cell(this).expect("it was checked");
    Ok(cell.borrow_mut())
}

/// A random number of the system, or 0 if there is none.
fn system_random() -> u64 {
    #[cfg(feature = "std")]
    return std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), 0);
    #[cfg(not(feature = "std"))]
    0
}

/// Always gives another sequence, even if the clock stands still.
fn seed_from_clock(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
    vm.random_seeds += 1;
    let start = vm.config.random_seed.unwrap_or_else(|| {
        let time = (vm.config.clock)().to_bits();
        time ^ *vm.system_seed.get_or_insert_with(system_random)
    });
    let mut seed = start ^ vm.random_seeds.wrapping_mul(0xd134_2543_de82_ef95);
    // The generator SplitMix64.
    let state = core::array::from_fn(|_| {
        seed = seed.wrapping_add(STEP);
        let mut mixed = (seed ^ (seed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed >> 32) as u32
    });
    generator(vm, args[0])?.state = state;
    Ok(Value::NULL)
}

fn seed_from_number(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let seed = vm.expect_number(args[1], "Seed")?;
    generator(vm, args[0])?.state = c_random(to_u32(seed));
    Ok(Value::NULL)
}

fn seed_from_state(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let mut state = [0; 16];
    for (word, &seed) in state.iter_mut().zip(&args[1..]) {
        *word = to_u32(vm.expect_number(seed, "Seed")?);
    }
    generator(vm, args[0])?.state = state;
    Ok(Value::NULL)
}

/// A number from 0 to 1, without 1, that uses all 53 bits of precision.
fn float(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let mut generator = generator(vm, args[0])?;
    let high = u64::from(generator.next()) << 21;
    let low = u64::from(generator.next()) & ((1 << 21) - 1);
    let range = (1u64 << 53) as f64;
    Ok(Value::number((high + low) as f64 / range))
}

fn int(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    Ok(Value::number(generator(vm, args[0])?.next().into()))
}
