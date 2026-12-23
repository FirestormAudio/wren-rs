/// Test: Basic WrenForeign derive on a default struct.
use wren_core::foreign::WrenForeign as _;
use wren_macros::WrenForeign;

#[derive(Default, WrenForeign)]
struct Counter {
    value: f64,
}

fn main() {
    // Verify the derived trait impl exists
    assert_eq!(Counter::class_name(), "Counter");
    // Verify __register_base is generated
    let _decl = Counter::__wren_declaration_base();
    assert!(_decl.contains("foreign class Counter"));
}
