//! Upstream's VM.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ffi::{CStr, c_char, c_int, c_void};
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::bench::{HEAP_GROWTH_PERCENT, INITIAL_HEAP_SIZE, MIN_HEAP_SIZE, Output};
use crate::platform;

#[repr(C)]
struct WrenVm {
    _private: [u8; 0],
}

type Reallocate = unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> *mut c_void;
type Write = unsafe extern "C" fn(*mut WrenVm, *const c_char);
type OnError = unsafe extern "C" fn(*mut WrenVm, c_int, *const c_char, c_int, *const c_char);

/// `WrenConfiguration` in `wren.h`.
#[repr(C)]
struct Configuration {
    reallocate: Option<Reallocate>,
    resolve_module: *const c_void,
    load_module: *const c_void,
    bind_foreign_method: *const c_void,
    bind_foreign_class: *const c_void,
    write: Option<Write>,
    error: Option<OnError>,
    initial_heap_size: usize,
    min_heap_size: usize,
    heap_growth_percent: c_int,
    user_data: *mut c_void,
}

unsafe extern "C" {
    fn wrenNewVM(configuration: *mut Configuration) -> *mut WrenVm;
    fn wrenFreeVM(vm: *mut WrenVm);
    fn wrenInterpret(vm: *mut WrenVm, module: *const c_char, source: *const c_char) -> c_int;
    fn wrenGetUserData(vm: *mut WrenVm) -> *mut c_void;
}

pub struct CVm {
    vm: *mut WrenVm,
    // The VM has a pointer to this.
    output: *const Output,
}

impl CVm {
    pub fn new(output: &Output) -> Self {
        LONGEST.store(0, Relaxed);
        let output = Output::into_raw(output.clone());
        let mut configuration = Configuration {
            reallocate: Some(crate::heap::reallocate),
            resolve_module: ptr::null(),
            load_module: ptr::null(),
            bind_foreign_method: ptr::null(),
            bind_foreign_class: ptr::null(),
            write: Some(write),
            error: Some(on_error),
            initial_heap_size: INITIAL_HEAP_SIZE,
            min_heap_size: MIN_HEAP_SIZE,
            heap_growth_percent: HEAP_GROWTH_PERCENT as c_int,
            user_data: output.cast_mut().cast(),
        };
        // SAFETY: the configuration is complete, and the VM copies it.
        let vm = unsafe { wrenNewVM(&mut configuration) };
        assert!(!vm.is_null(), "out of memory");
        Self { vm, output }
    }

    /// `source` ends with a zero byte.
    pub fn interpret(&mut self, source: &CStr) -> Result<(), String> {
        // SAFETY: the VM is valid until `self` is dropped.
        match unsafe { wrenInterpret(self.vm, c"main".as_ptr(), source.as_ptr()) } {
            0 => Ok(()),
            _ => Err("see the output".to_string()),
        }
    }

    /// How long the longest collection since the VM was created took, in
    /// microseconds.
    pub fn longest_pause(&self) -> u32 {
        LONGEST.load(Relaxed)
    }
}

impl Drop for CVm {
    fn drop(&mut self) {
        // SAFETY: both are valid, and not used afterwards.
        unsafe {
            wrenFreeVM(self.vm);
            drop(Output::from_raw(self.output));
        }
    }
}

unsafe fn append(vm: *mut WrenVm, text: &[u8]) {
    // SAFETY: the user data is the output, which lives as long as the VM.
    unsafe { Output::append_raw(wrenGetUserData(vm).cast_const().cast(), text) };
}

unsafe extern "C" fn write(vm: *mut WrenVm, text: *const c_char) {
    // SAFETY: the VM passes a valid string.
    unsafe { append(vm, CStr::from_ptr(text).to_bytes()) };
}

unsafe extern "C" fn on_error(
    vm: *mut WrenVm,
    _kind: c_int,
    module: *const c_char,
    line: c_int,
    message: *const c_char,
) {
    // Runtime errors have no module.
    let text = |pointer: *const c_char| {
        if pointer.is_null() {
            Vec::new()
        } else {
            // SAFETY: the VM passes valid strings.
            unsafe { CStr::from_ptr(pointer) }.to_bytes().to_vec()
        }
    };
    let (module, message) = (text(module), text(message));
    let message = format!(
        "[{} {line}] {}\n",
        String::from_utf8_lossy(&module),
        String::from_utf8_lossy(&message)
    );
    // SAFETY: called by the VM.
    unsafe { append(vm, message.as_bytes()) };
}

static STARTED: AtomicU32 = AtomicU32::new(0);
static LONGEST: AtomicU32 = AtomicU32::new(0);

/// Called by `csrc/vm.c` before and after each collection.
#[unsafe(no_mangle)]
extern "C" fn bench_collection(starts: bool) {
    let now = platform::micros() as u32;
    if starts {
        STARTED.store(now, Relaxed);
    } else {
        LONGEST.fetch_max(now.wrapping_sub(STARTED.load(Relaxed)), Relaxed);
    }
}
