//! Source-level debugger (feature = "debug").
//!
//! A VM tells a [`DebugHook`] about each line and each error. The hook decides
//! whether to stop there. Then it parks the thread of the VM, and services commands
//! from a [`DebugSession`] controller over channels until told to resume.
//!
//! The hook works with each VM that implements [`Program`]. For the C VM, a single
//! process-global trampoline is installed into the interpreter and dispatches on
//! thread-local session state, so it is a no-op on threads with no active session.
mod breakpoints;
mod c_vm;
mod eval;
mod hook;
mod info;
mod inspect;
mod program;
mod session;
#[cfg(test)]
mod tests;

pub use breakpoints::*;
pub(crate) use c_vm::is_attached;
pub use c_vm::{install, uninstall};
pub use hook::DebugHook;
pub(crate) use info::{register_class_fields, register_debug_info};
pub use program::*;
pub use session::*;
