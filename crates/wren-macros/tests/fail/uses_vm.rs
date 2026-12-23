/// Only the Rust VM can be passed to methods.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren]
    fn a(&self, vm: &Vm) {}
}

fn main() {}
