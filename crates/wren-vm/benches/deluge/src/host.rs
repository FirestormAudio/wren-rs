//! Runs the benchmarks on Linux, to check them without a Deluge.

use std::sync::LazyLock;
use std::time::Instant;

use crate::bench::{Results, steps};

/// Microseconds since some moment.
pub fn micros() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

/// Do all measurements, or only those with one of the arguments in their names.
pub fn run() {
    micros();
    let names: Vec<String> = std::env::args().skip(1).collect();
    let mut results = Results::new();
    for step in steps() {
        let text = step.to_string();
        if !names.is_empty() && !names.iter().any(|name| text.contains(name)) {
            continue;
        }
        eprintln!("{step}");
        results.measure(step);
    }
    for line in results.report() {
        println!("{line}");
    }
}
