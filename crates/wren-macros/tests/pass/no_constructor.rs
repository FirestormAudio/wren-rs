/// A class without constructor needs no `Default`.
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(WrenForeign)]
#[wren_class(no_constructor)]
struct Node(f64);

#[wren_methods]
impl Node {
    #[wren(getter)]
    fn id(&self) -> f64 {
        self.0
    }
}

fn main() {
    let _ = Node(1.0);
    assert_eq!(Node::to_wren(), "foreign class Node {\n    foreign id\n}");
}
