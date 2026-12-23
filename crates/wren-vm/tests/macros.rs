//! The tests of the macros that don't depend on the VM.

#![cfg(feature = "macros")]
#![allow(clippy::all, clippy::pedantic, dead_code, unused_imports)]

extern crate wren_vm as wren;

/// The names that these tests import.
mod wren_core {
    pub mod error {
        pub use wren::WrenResult;
    }
    pub mod foreign {
        pub use wren::{FromWren, List, Mismatch, Value, WrenForeign};
    }
}

macro_rules! same_tests {
    ($($name:ident: $path:literal,)*) => {
        $(mod $name {
            use super::wren_core;
            include!($path);

            #[test]
            fn works_with_this_vm() {
                main();
            }
        })*
    };
}

same_tests! {
    constructor: "../../wren-macros/tests/pass/constructor.rs",
    no_constructor: "../../wren-macros/tests/pass/no_constructor.rs",
    references: "../../wren-macros/tests/pass/references.rs",
    wren_methods: "../../wren-macros/tests/pass/wren_methods_basic.rs",
}
