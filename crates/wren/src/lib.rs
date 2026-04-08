//! # Wren - A fast, embeddable scripting language
//!
//! This is the unified Rust API for Wren, backed by the C Wren VM for
//! optimal performance.
//!
//! ## Quick Start
//!
//! ```no_run
//! use wren::WrenVm;
//!
//! let mut vm = WrenVm::new(|text| print!("{}", text));
//! vm.interpret("main", r#"System.print("Hello from Wren!")"#).unwrap();
//! ```
//!
//! ## Foreign Functions with Macros
//!
//! ```ignore
//! use wren::{WrenVm, WrenForeign, ForeignMethodRegistry, ForeignClassRegistry};
//! use wren_macros::{WrenForeign, wren_class, wren_methods};
//!
//! #[derive(Default, WrenForeign)]
//! #[wren_class(name = "Counter")]
//! struct Counter { value: f64 }
//!
//! #[wren_methods]
//! impl Counter {
//!     #[wren(constructor)]
//!     fn new() -> Self { Counter { value: 0.0 } }
//!
//!     #[wren]
//!     fn increment(&mut self, amount: f64) { self.value += amount; }
//!
//!     #[wren(getter)]
//!     fn value(&self) -> f64 { self.value }
//! }
//!
//! fn main() {
//!     let mut methods = ForeignMethodRegistry::new();
//!     let mut classes = ForeignClassRegistry::new();
//!     Counter::register_methods(&mut methods);
//!     Counter::register_class(&mut classes);
//!
//!     let mut vm = WrenVm::with_foreign(
//!         |text| print!("{}", text),
//!         None, None, methods, classes,
//!     );
//!     vm.interpret("main", r#"
//!         foreign class Counter {
//!             construct new() {}
//!             foreign increment(amount)
//!             foreign value
//!         }
//!         var c = Counter.new()
//!         c.increment(5)
//!         System.print(c.value)  // 5
//!     "#).unwrap();
//! }
//! ```

// Re-export everything from wren-core (compiler, foreign traits, types, VM, etc.)
pub use wren_core::*;

// Re-export proc macros
pub use wren_macros::{wren_class, wren_methods, WrenForeign};

// Re-export the C-backend VM as the primary VM type
pub use wren_core::vm::CBackendError;
pub use wren_core::vm::CWrenVm as WrenVm;
pub use wren_core::vm::Result as WrenVmResult;

/// Prelude module for convenient imports
pub mod prelude {
    pub use crate::foreign::{
        ForeignClassMethods, ForeignClassRegistry, ForeignMethodRegistry, FromSlot, ToSlot,
        TypedSlot, WrenForeign, WrenSlotApi, WrenType,
    };
    pub use crate::objects::ForeignMethodFn;
    pub use crate::value::Value;
    pub use crate::{CBackendError, WrenVm};
    pub use wren_macros::{wren_class, wren_methods, WrenForeign};
}
