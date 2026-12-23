/// Test: wren_methods attribute generates register() and to_wren().
use wren_core::foreign::WrenForeign as _;
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(Default, WrenForeign)]
struct Calculator {
    #[wren(getter)]
    result: f64,
}

#[wren_methods]
impl Calculator {
    #[wren]
    fn add(&mut self, a: f64, b: f64) {
        self.result = a + b;
    }

    /// These parameters have names that are keywords in Wren.
    #[wren]
    fn keywords(&self, this: f64, r#in: f64, last: f64) -> f64 {
        this + r#in + last
    }

    #[wren(getter)]
    fn get_result(&self) -> f64 {
        self.result
    }
}

fn main() {
    let wren_code = Calculator::to_wren();
    assert!(wren_code.contains("foreign class Calculator"));
    assert!(wren_code.contains("foreign add("));
    assert!(wren_code.contains("foreign keywords(arg0, arg1, last)"));
    assert!(wren_code.contains("foreign get_result"));
}
