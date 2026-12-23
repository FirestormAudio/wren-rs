/// What an argument borrows ends with the call.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct A;

#[wren_methods]
impl A {
    #[wren]
    fn a(&self, name: &str) {
        std::thread::spawn(move || println!("{name}"));
    }
}

fn main() {}
