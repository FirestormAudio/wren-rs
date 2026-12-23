use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren(getter)]
    fn a(&self, x: f64) -> f64 { x }
}

fn main() {}
