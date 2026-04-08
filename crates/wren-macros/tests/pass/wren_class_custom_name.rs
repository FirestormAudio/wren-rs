/// Test: wren_class attribute with custom name.
use wren_macros::wren_class;

#[wren_class(name = "CustomName")]
struct MyRustStruct {
    data: i32,
}

fn main() {
    assert_eq!(MyRustStruct::wren_class_name(), "CustomName");
}
