/// The class name and module apply to the declaration and to `ToSlot`.
use wren_core::foreign::WrenForeign as _;
use wren_macros::WrenForeign;

#[derive(Default, WrenForeign)]
#[wren_class(name = "CustomName", module = "shapes")]
struct MyRustStruct {
    #[wren(getter, name = "data")]
    _data: f64,
}

fn main() {
    assert_eq!(MyRustStruct::class_name(), "CustomName");
    assert_eq!(MyRustStruct::module_name(), "shapes");
    assert_eq!(
        MyRustStruct::__wren_declaration_base(),
        "foreign class CustomName {\n    construct new() {}\n    foreign data\n}"
    );
}
