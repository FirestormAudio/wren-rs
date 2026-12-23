/// No VM can do this.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren(constructor)]
    fn a(vm: &mut Vm) -> Self {
        Self
    }
}

fn main() {}
