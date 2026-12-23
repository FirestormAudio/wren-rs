//! A VM for Wren without unsafe code.
//!
//! Objects are referred to by index instead of by pointer. A bug in the VM, such
//! as collecting an object too early, can therefore make a script misbehave or
//! panic, but can't corrupt memory.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(dead_code)] // TODO: remove when all parts are there.

extern crate alloc;
#[cfg(test)]
extern crate std;

mod builtins;
mod bytecode;
mod classes;
mod error;
mod fibers;
mod heap;
mod interpreter;
mod loader;
mod modules;
mod number_format;
mod symbols;
mod value;
mod vm;

pub use error::{Error, RuntimeError, StackFrame};
pub use vm::{CompileErrorFn, Config, LoadModuleFn, ResolveModuleFn, Stats, Vm, WriteFn};
pub use wren_compiler::CompileError;
