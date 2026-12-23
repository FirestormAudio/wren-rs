/// Only the Rust VM can be entered again.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren]
    fn a(&mut self, vm: &mut Vm, x: f64) {}
}

fn main() {}
