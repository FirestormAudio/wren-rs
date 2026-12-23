use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren(constructor)]
    fn a() -> Self { Self }
    #[wren(constructor)]
    fn b() -> Self { Self }
}

fn main() {}
