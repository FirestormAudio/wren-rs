//! Runs a script from standard input with upstream Wren.

use std::ffi::{c_char, c_int, CString};
use std::io::Read;

extern "C" {
    fn runReference(source: *const c_char) -> c_int;
}

fn main() {
    let mut source = Vec::new();
    std::io::stdin()
        .read_to_end(&mut source)
        .expect("cannot read the script");
    let source = CString::new(source).expect("the script contains a NUL byte");
    // SAFETY: `source` is NUL-terminated and outlives the call.
    std::process::exit(unsafe { runReference(source.as_ptr()) });
}
