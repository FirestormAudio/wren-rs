//! A VM for Wren without unsafe code.
//!
//! Objects are referred to by index instead of by pointer. A bug in the VM, such
//! as collecting an object too early, can therefore make a script misbehave or
//! panic, but can't corrupt memory.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

mod builtins;
mod bytecode;
mod classes;
#[cfg(feature = "debugger")]
pub mod debugger;
mod error;
mod fibers;
#[cfg(feature = "std")]
mod files;
mod heap;
mod host;
mod interpreter;
mod loader;
mod modules;
mod number_format;
mod symbols;
mod value;
mod vm;
mod watch;

pub use core::cell::{Ref, RefMut};
pub use error::{Error, RuntimeError, StackFrame, WrenResult};
pub use host::{
    Args, Bindings, Call, Class, FromWren, Function, Handle, IntoWren, Kind, List, ListMut, Map,
    MapMut, Method, Mismatch, Out, Returned, Signature, Value, WrenForeign,
};
pub use vm::{CompileErrorFn, Config, LoadModuleFn, ResolveModuleFn, Stats, Vm, WriteFn};
pub use wren_compiler::CompileError;
#[cfg(feature = "macros")]
pub use wren_macros::{wren, wren_methods, WrenForeign};

/// The same as [`Error`], which is its name in the crate for the C VM.
pub type WrenError = Error;

#[doc(hidden)]
pub use host::private as __private;

/// What most programs need, to import with `use wren_vm::prelude::*`.
pub mod prelude {
    pub use crate::{
        Bindings, Config, Error, FromWren, Function, Handle, IntoWren, List, Map, Mismatch, Out,
        Ref, RefMut, Value, Vm, WrenError, WrenForeign, WrenResult,
    };
    #[cfg(feature = "macros")]
    pub use wren_macros::{wren, wren_methods};
}

/// Compiles and runs the examples in the README.
#[cfg(all(doctest, feature = "macros"))]
#[doc = include_str!("../README.md")]
struct Readme;
