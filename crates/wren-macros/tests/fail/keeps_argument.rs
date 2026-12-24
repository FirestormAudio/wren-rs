/// What an argument borrows ends with the call.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren]
    fn a(&self, name: &str) {
        let _kept: &'static str = name;
    }
}

fn main() {}
