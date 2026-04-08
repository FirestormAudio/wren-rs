/// Test: wren_class attribute generates wren_class_name().
use wren_macros::wren_class;

#[wren_class]
struct MyEntity {
    name: String,
}

fn main() {
    assert_eq!(MyEntity::wren_class_name(), "MyEntity");
}
