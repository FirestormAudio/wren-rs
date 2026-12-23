//! Source-level debug hook for the C Wren VM (feature = "debug").
//!
//! A single process-global trampoline is installed into the C interpreter and
//! dispatches on thread-local session state, so it is a no-op on threads with
//! no active session. On a breakpoint line the trampoline parks the VM thread
//! inside the hook and services commands from a [`DebugSession`] controller
//! over channels until told to resume.
mod breakpoints;
mod eval;
mod hook;
mod info;
mod inspect;
mod session;
#[cfg(test)]
mod tests;

pub use breakpoints::*;
pub(crate) use hook::is_attached;
pub use hook::{install, uninstall, DebugHook};
pub(crate) use info::{register_class_fields, register_debug_info};
pub use session::*;
