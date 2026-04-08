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

    #[wren(getter)]
    fn get_result(&self) -> f64 {
        self.result
    }
}

fn main() {
    let wren_code = Calculator::to_wren();
    assert!(wren_code.contains("foreign class Calculator"));
    assert!(wren_code.contains("foreign add("));
    assert!(wren_code.contains("foreign get_result"));
}
