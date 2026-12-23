use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren(gettter)]
    fn a(&self) {}
}

fn main() {}
