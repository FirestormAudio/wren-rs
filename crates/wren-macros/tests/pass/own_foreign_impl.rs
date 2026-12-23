/// With `#[wren_allocate]`, the host decides how objects are made.
use wren_core::error::WrenResult;
use wren_core::foreign::{ForeignClassRegistry, ForeignMethodRegistry, WrenSlotApi};
use wren_macros::{WrenForeign, wren, wren_methods};

#[derive(WrenForeign)]
#[wren_allocate]
struct Port(f64);

impl wren_core::WrenForeign for Port {
    fn allocate(vm: &dyn WrenSlotApi) -> WrenResult<Self> {
        vm.get_slot_double(1).map(Self)
    }

    fn class_name() -> &'static str {
        "Socket"
    }

    fn constructor_signature() -> &'static str {
        "open(number)"
    }
}

#[wren_methods]
impl Port {
    #[wren(getter)]
    fn number(&self) -> f64 {
        self.0
    }
}

fn main() {
    let (mut classes, mut methods) = (ForeignClassRegistry::new(), ForeignMethodRegistry::new());
    Port::register(&mut classes, &mut methods);
    let mut vm =
        wren_core::CWrenVm::with_foreign(|_| {}, None, None, methods, classes);
    vm.interpret("main", &Port::to_wren()).unwrap();
    vm.interpret("main", "if (Socket.open(7).number != 7) Fiber.abort(\"wrong\")")
        .unwrap();
}
