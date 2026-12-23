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
//! ```
//! use wren::prelude::*;
//!
//! #[derive(WrenForeign)]
//! struct Counter { value: f64 }
//!
//! #[wren_methods]
//! impl Counter {
//!     #[wren(constructor)]
//!     fn new(start: f64) -> Self { Counter { value: start } }
//!
//!     #[wren]
//!     fn increment(&mut self, amount: f64) { self.value += amount; }
//!
//!     #[wren(getter)]
//!     fn value(&self) -> f64 { self.value }
//! }
//!
//! let mut methods = ForeignMethodRegistry::new();
//! let mut classes = ForeignClassRegistry::new();
//! Counter::register(&mut classes, &mut methods);
//!
//! let mut vm = WrenVm::with_foreign(
//!     |text| print!("{text}"),
//!     None, None, methods, classes,
//! );
//! // Declares the class: foreign class Counter { ... }
//! vm.interpret("main", &Counter::to_wren()).unwrap();
//! vm.interpret("main", r#"
//!     var c = Counter.new(1)
//!     c.increment(5)
//!     System.print(c.value)  // 6
//! "#).unwrap();
//! ```

// Re-export everything from wren-core (compiler, foreign traits, types, VM, etc.)
pub use wren_core::*;

// Re-export proc macros
pub use wren_macros::{wren, wren_methods, WrenForeign};

// The values of scripts, not the constants of the compiler.
pub use std::cell::{Ref, RefMut};
pub use wren_core::foreign::{List, Map, Mismatch, Out, Value};

// The same name as in `wren-vm`.
pub use wren_core::WrenError as Error;

// Re-export the C-backend VM as the primary VM type
pub use wren_core::vm::CWrenVm as WrenVm;

/// Compiles and runs the examples in the READMEs.
#[cfg(doctest)]
mod readmes {
    #[doc = include_str!("../README.md")]
    struct Wren;
    #[doc = include_str!("../../wren-macros/README.md")]
    struct Macros;
    #[doc = include_str!("../../../README.md")]
    struct Workspace;
}

/// Prelude module for convenient imports
pub mod prelude {
    pub use crate::foreign::{
        ForeignClassMethods, ForeignClassRegistry, ForeignMethodRegistry, FromSlot, FromWren,
        Function, Handle, IntoWren, List, Map, Mismatch, Out, ToSlot, TypedSlot, Value,
        WrenForeign, WrenSlotApi, WrenType,
    };
    pub use crate::objects::ForeignMethodFn;
    pub use crate::{Error, Ref, RefMut, WrenError, WrenResult, WrenVm};
    pub use wren_macros::{wren, wren_methods, WrenForeign};
}
