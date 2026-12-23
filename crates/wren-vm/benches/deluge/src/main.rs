//! Compares the C VM and the safe Rust VM on the Deluge. See README.md.

#![cfg_attr(target_os = "none", no_std, no_main)]
#![cfg_attr(target_os = "none", feature(impl_trait_in_assoc_type))]

extern crate alloc;

mod bench;
mod c_vm;
mod heap;
mod programs;

#[cfg(target_os = "none")]
#[path = "device.rs"]
mod platform;
#[cfg(not(target_os = "none"))]
#[path = "host.rs"]
mod platform;

#[cfg(not(target_os = "none"))]
fn main() {
    platform::run();
}
