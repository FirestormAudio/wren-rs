/// Test: WrenForeign derive with getter fields.
use wren_core::foreign::WrenForeign as _;
use wren_macros::WrenForeign;

#[derive(Default, WrenForeign)]
struct Point {
    #[wren(getter)]
    x: f64,
    #[wren(getter)]
    y: f64,
}

fn main() {
    let decl = Point::__wren_declaration_base();
    assert!(decl.contains("foreign class Point"));
    assert!(decl.contains("foreign x"));
    assert!(decl.contains("foreign y"));
}
