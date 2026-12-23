//! The one allocator, which both VMs use.
//!
//! On the Deluge it is the one that `wren-firmware` uses: SRAM until that is
//! full, then SDRAM.

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[global_allocator]
static GLOBAL: Counting = Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static USED_SDRAM: AtomicBool = AtomicBool::new(false);

struct Counting;

// SAFETY: `memory` upholds the contract.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promise.
        let memory = unsafe { memory::allocate(layout) };
        if !memory.is_null() {
            grow(layout.size());
        }
        memory
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the caller's promise.
        unsafe { memory::free(memory, layout) };
    }

    // `realloc` stays the default, which copies. `reallocate` does the same.
}

fn grow(size: usize) {
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}

/// Bytes in use.
pub fn live() -> usize {
    LIVE.load(Relaxed)
}

/// Start measuring anew.
pub fn reset_peak() {
    PEAK.store(live(), Relaxed);
    USED_SDRAM.store(false, Relaxed);
}

/// The most bytes in use at once since the last reset.
pub fn peak() -> usize {
    PEAK.load(Relaxed)
}

/// Whether SRAM was full at some time since the last reset.
pub fn used_sdram() -> bool {
    USED_SDRAM.load(Relaxed)
}

/// C does not pass the size when it frees memory, so it is stored in front.
const HEADER: usize = 16;

fn with_header(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.checked_add(HEADER)?, HEADER).ok()
}

/// `reallocateFn` of the C VM. The header is not counted as memory in use.
pub unsafe extern "C" fn reallocate(old: *mut c_void, size: usize, _: *mut c_void) -> *mut c_void {
    let mut new = ptr::null_mut::<u8>();
    if size != 0 {
        let Some(layout) = with_header(size) else {
            return ptr::null_mut();
        };
        // SAFETY: the size is not zero, and there is room for the header.
        unsafe {
            let start = memory::allocate(layout);
            if start.is_null() {
                return ptr::null_mut();
            }
            start.cast::<usize>().write(size);
            new = start.add(HEADER);
        }
        grow(size);
    }
    if !old.is_null() {
        // SAFETY: this function returned `old`, so its header is in front.
        unsafe {
            let start = old.cast::<u8>().sub(HEADER);
            let old_size = start.cast::<usize>().read();
            if !new.is_null() {
                ptr::copy_nonoverlapping(old.cast(), new, old_size.min(size));
            }
            LIVE.fetch_sub(old_size, Relaxed);
            let layout = Layout::from_size_align_unchecked(old_size + HEADER, HEADER);
            memory::free(start, layout);
        }
    }
    new.cast()
}

#[cfg(target_os = "none")]
mod memory {
    use super::{Relaxed, USED_SDRAM};
    use core::alloc::{Allocator, Layout};
    use core::ptr::{self, NonNull};
    use deluge::heap::{SDRAM, SRAM, Spill};

    static HEAP: Spill = Spill::new(&SRAM, &SDRAM);

    pub unsafe fn allocate(layout: Layout) -> *mut u8 {
        match HEAP.allocate(layout) {
            Ok(memory) => {
                if !SRAM.contains(memory.cast()) {
                    USED_SDRAM.store(true, Relaxed);
                }
                memory.as_ptr().cast()
            }
            Err(_) => ptr::null_mut(),
        }
    }

    pub unsafe fn free(memory: *mut u8, layout: Layout) {
        // SAFETY: `memory` came from `allocate` with this layout.
        unsafe { HEAP.deallocate(NonNull::new_unchecked(memory), layout) };
    }
}

#[cfg(not(target_os = "none"))]
mod memory {
    use core::alloc::{GlobalAlloc, Layout};
    use std::alloc::System;

    pub unsafe fn allocate(layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promise.
        unsafe { System.alloc(layout) }
    }

    pub unsafe fn free(memory: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise.
        unsafe { System.dealloc(memory, layout) };
    }
}
