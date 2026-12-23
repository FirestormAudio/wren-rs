/// The option and the method contradict each other.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(WrenForeign)]
#[wren_class(no_constructor)]
struct A;

#[wren_methods]
impl A {
    #[wren(constructor)]
    fn new() -> Self {
        Self
    }
}

fn main() {}
