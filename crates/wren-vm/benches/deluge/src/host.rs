//! Runs the benchmarks on Linux, to check them without a Deluge.

use std::sync::LazyLock;
use std::time::Instant;

use crate::bench::{Results, steps};

/// Microseconds since some moment.
pub fn micros() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

pub fn run() {
    micros();
    let mut results = Results::new();
    for step in steps() {
        eprintln!("{step}");
        results.measure(step);
    }
    for line in results.report() {
        println!("{line}");
    }
}
