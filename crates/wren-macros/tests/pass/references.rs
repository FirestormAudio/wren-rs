/// Methods with lifetimes, references and unusual receivers.
use wren_core::foreign::{FromWren, List, Mismatch, Value};
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Clone, Copy, Default, WrenForeign)]
struct Point {
    #[wren(getter)]
    x: f64,
}

struct Name<'a>(&'a str);

impl<'a> FromWren<'a> for Name<'a> {
    const EXPECTED: &'static str = "a name";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        <&str>::from_wren(value).map(Self)
    }
}

#[wren_methods]
impl Point {
    #[wren]
    fn by_value(self, mut factor: f64) -> f64 {
        factor += 1.0;
        self.x * factor
    }

    #[wren]
    fn typed_receiver(self: &mut Self, other: &mut Point, copy: Self) -> f64 {
        std::mem::swap(self, other);
        copy.x
    }

    #[wren]
    fn lifetimes<'a>(&'a self, name: &'a str, _names: Vec<(&str, Option<Name<'_>>)>) -> &'a str {
        name
    }

    #[wren]
    fn list(&self, list: List<'_>, _name: Name) -> usize {
        list.len()
    }

    #[wren(static)]
    fn constant() -> &'static str {
        "constant"
    }
}

fn main() {
    let point = Point { x: 1.0 };
    assert_eq!(point.by_value(1.0), 2.0);
    assert!(Point::to_wren().contains("foreign lifetimes(name, arg1)"));
}
