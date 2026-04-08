/// Test: Basic WrenForeign derive on a default struct.
use wren_core::foreign::WrenForeign as _;
use wren_macros::WrenForeign;

#[derive(Default, WrenForeign)]
struct Counter {
    value: f64,
}

fn main() {
    // Verify the derived trait impl exists
    let _size = Counter::size_of();
    // Verify __register_base and wren_allocator are generated
    let _decl = Counter::__wren_declaration_base();
    assert!(_decl.contains("foreign class Counter"));
}
