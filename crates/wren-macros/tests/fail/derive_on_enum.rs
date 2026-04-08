/// Test: WrenForeign derive should fail on an enum.
use wren_macros::WrenForeign;

#[derive(WrenForeign)]
enum NotAStruct {
    A,
    B,
}

fn main() {}
