/// A constructor replaces `Default`, and may fail.
use wren_core::error::WrenResult;
use wren_core::foreign::WrenForeign as _;
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(WrenForeign)]
struct Port(f64);

#[wren_methods]
impl Port {
    #[wren(constructor, name = "open")]
    fn create(number: f64, _unused: bool) -> WrenResult<Self> {
        if number < 0.0 {
            return Err("negative port".into());
        }
        Ok(Self(number))
    }

    #[wren(static, getter)]
    fn lowest() -> f64 {
        0.0
    }

    #[wren(getter)]
    fn number(&self) -> f64 {
        self.0
    }
}

fn main() {
    assert_eq!(Port::constructor_signature(), "open(number, arg1)");
    assert_eq!(
        Port::to_wren(),
        "foreign class Port {\n    construct open(number, arg1) {}\n    \
         foreign static lowest\n    foreign number\n}"
    );
}
