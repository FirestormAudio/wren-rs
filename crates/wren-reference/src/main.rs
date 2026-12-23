//! Runs a script from standard input with upstream Wren. The exit code is 3 if it
//! takes too long.
//!
//! Modules that the script can import follow it. Before each are a character 1, its
//! name, and a line break.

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
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        std::process::exit(3);
    });
    // SAFETY: `source` is NUL-terminated and outlives the call.
    std::process::exit(unsafe { runReference(source.as_ptr()) });
}
