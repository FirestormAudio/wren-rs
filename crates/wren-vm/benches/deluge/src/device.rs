//! Runs the benchmarks on the Deluge.

use alloc::format;
use alloc::vec::Vec;
use core::arch::asm;

use deluge::Deluge;
use deluge::time::{Instant, Timer};
use log::info;

use crate::bench::{Results, steps};

/// Microseconds since some moment, from the hardware timer OSTM0.
pub fn micros() -> u64 {
    Instant::now().as_micros()
}

#[deluge::app]
async fn main(_deluge: Deluge) {
    // Time to connect, because USB stands still during a measurement.
    for seconds in (1..=8).rev() {
        info!(target: "bench", "starting in {seconds} s");
        Timer::after_secs(1).await;
    }

    let mut about = Vec::new();
    about.push(format!(
        "CPU at {} MHz (measured), {}",
        cpu_mhz(),
        processor_state()
    ));
    about.push(format!(
        "heap: TLSF, {} KiB SRAM, then SDRAM. VMs: {}",
        deluge::heap::SRAM.size() / 1024,
        if cfg!(feature = "c-only") {
            "only C"
        } else {
            "C -O2, Rust opt-level 3 with fat LTO"
        }
    ));

    let mut results = Results::new();
    for step in steps() {
        info!(target: "bench", "running {step}");
        // Lets USB send that, and answer the computer.
        Timer::after_millis(50).await;
        results.measure(step);
    }

    let mut lines = about;
    lines.extend(results.report());
    loop {
        info!(target: "bench", "==== results, repeated every 5 s ====");
        for line in &lines {
            info!(target: "bench", "{line}");
            // The buffer for USB is small.
            Timer::after_millis(5).await;
        }
        Timer::after_secs(5).await;
    }
}

/// Compares the cycle counter with the hardware timer.
fn cpu_mhz() -> u32 {
    // SAFETY: nothing else uses the performance counters. This starts the cycle
    // counter, without a divider.
    unsafe {
        asm!(
            "mcr p15, 0, {control}, c9, c12, 0",
            "mcr p15, 0, {cycles}, c9, c12, 1",
            "isb",
            control = in(reg) 0b101_u32,
            cycles = in(reg) 1_u32 << 31,
            options(nomem, nostack),
        );
    }
    let cycles = || {
        let count: u32;
        // SAFETY: only reads the counter.
        unsafe { asm!("mrc p15, 0, {}, c9, c13, 0", out(reg) count, options(nomem, nostack)) };
        count
    };
    const MICROS: u64 = 100_000;
    let (start, first) = (micros(), cycles());
    while micros() - start < MICROS {}
    let (elapsed, count) = (micros() - start, cycles().wrapping_sub(first));
    ((u64::from(count) + elapsed / 2) / elapsed) as u32
}

/// Which parts of the processor that matter for speed are on.
fn processor_state() -> impl core::fmt::Display {
    const L2_CONTROL: *const u32 = 0x3FFF_F100 as *const u32;
    let (sctlr, fpexc): (u32, u32);
    // SAFETY: only reads registers. deluge-sdk has mapped the L2 cache's.
    let l2 = unsafe {
        asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) sctlr, options(nomem, nostack));
        asm!("vmrs {}, fpexc", out(reg) fpexc, options(nomem, nostack));
        L2_CONTROL.read_volatile()
    };
    let on = |register: u32, bit: u32| {
        if register & (1 << bit) != 0 {
            "on"
        } else {
            "OFF"
        }
    };
    format!(
        "MMU {}, L1 I {}, L1 D {}, L2 {}, branch prediction {}, FPU {}",
        on(sctlr, 0),
        on(sctlr, 12),
        on(sctlr, 2),
        on(l2, 0),
        on(sctlr, 11),
        on(fpexc, 30),
    )
}
