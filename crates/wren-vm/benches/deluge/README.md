# Wren on the Deluge: C VM against Rust VM

A firmware image for the Synthstrom Deluge (RZ/A1L, Cortex-A9) that runs eight of
upstream's benchmarks, and one that switches between fibers. It runs them on upstream's
C VM and on `wren-vm`, and prints a table over USB. It runs from RAM and writes nothing
to the flash or the SD card. Switch the Deluge off and on to get rid of it.

This is not part of the wren-rs workspace.

## Run

This needs `rustup`, `arm-none-eabi-gcc` with newlib, a checkout of `deluge-sdk`
(tested with commit `33752f85`) and its `cargo deluge` command.

Once, in this directory:

```sh
./setup.sh   # finds deluge-sdk next to wren-rs, or in $DELUGE_SDK
```

On the Deluge, open the app loader's menu, set `SETTINGS` > `DEV MODE` to `ON`, and
return to the boot menu. Connect USB. Then:

```sh
cargo deluge run --release --log
```

This builds, uploads to RAM, starts, and shows the output. The benchmarks start after
8 seconds, and announce each run. The table then repeats every 5 seconds, so
connecting later works too:

```sh
cargo deluge log
```

USB does not respond during a run, which takes up to a few seconds. If connecting
fails, try again.

To build without a Deluge, use `cargo build-bench`. The image is
`target/armv7a-none-eabihf/release/wren-deluge-bench`, which
`cargo deluge upload <path> --log` loads.

| Feature | Effect |
|---|---|
| `usb-log` | Prints over USB. This is the default. |
| `rtt` | Prints over RTT, for a debug probe. Use `--no-default-features --features rtt`. |
| `c-only` | Runs only the C VM. |

For example, `cargo build-bench --features c-only`, and then `cargo deluge upload`.

## Read the table

- **C ms**, **Rust ms**: the time of `interpret`, which includes compiling the script.
  Each run uses a new VM, and the VMs take turns.
- **ratio**: the median of Rust divided by that of C. Below 1, Rust is faster.
- **peak heap**: the most memory the VM had requested at once. For C this leaves out
  16 bytes per allocation that hold its size.
- **longest GC**: the longest collection. 0 if there was none.
- **output**: `same` if all runs of both VMs printed the same. `used SDRAM` means that
  the SRAM was full, and part of the heap was in slower memory.
- **new VM**: the time to create a VM, and its heap afterwards.

## What is compared

- `src/programs.rs` has the changes to upstream's benchmarks. They are smaller, to fit
  in SRAM and to take about a second.
- Startup, clocks, MMU, caches and FPU are those of `deluge-sdk`, like in
  `wren-firmware`. The first line of the results shows what is on, and the CPU clock
  as measured with the cycle counter. It should be 400 MHz.
- Times come from the hardware timer OSTM0, with a resolution of 1 µs. Interrupts stay
  on.
- Both VMs use the allocator of `wren-firmware`: TLSF in SRAM, and in SDRAM when that is
  full. The heap settings are also the same: first collection at 1 MiB, at least
  256 KiB, 50 % growth.
- The C VM is built from the unmodified sources with the compiler and flags of
  `wren-sys` in `deluge-wren` (`-O2`). `csrc/vm.c` turns on upstream's own tracing of
  collections, to time them.
- Rust is built with `opt-level = 3` and fat LTO. `wren-firmware` uses `opt-level = "s"`,
  so it would need an override for `wren-vm` to get the same speed.

## Without a Deluge

The same benchmarks run on Linux, or on a PC with `qemu-arm`. The times say nothing
about the Deluge.

```sh
cargo run --release --target armv7-unknown-linux-gnueabihf
```

Arguments choose the measurements, such as `-- yield` or `-- "yield 1/5 Rust"`.

## Results

On a Deluge on 23 December 2026, at 390 MHz (measured), with all caches on:

| | C ms | Rust ms | ratio | peak heap KiB, C / Rust | longest GC ms, C / Rust |
|---|---|---|---|---|---|
| fib | 1555.3 | 1186.2 | 0.76 | 131 / 232 | 0 / 0 |
| for | 174.5 | 120.3 | 0.69 | 895 / 902 | 0 / 0 |
| method_call | 1567.7 | 1581.7 | 1.01 | 143 / 250 | 0 / 0 |
| binary_trees | 1437.0 | 1070.0 | 0.74 | 1013 / 1143 | 18.3 / 1.8 |
| delta_blue | 4198.1 | 3904.7 | 0.93 | 1001 / 1244 | 24.5 / 6.8 |
| map_numeric | 176.8 | 105.0 | 0.59 | 844 / 905 | 2.0 / 0 |
| map_string | 238.1 | 179.5 | 0.75 | 1041 / 1180 | 16.8 / 12.4 |
| fibers | 17.0 | 18.5 | 1.09 | 590 / 480 | 0 / 0 |
| yield | 281.7 | 342.5 | 1.22 | 128 / 232 | 0 / 0 |
| new VM | 13.2 | 19.8 | 1.49 | 125 / 232 | |

The times are medians. All output was the same.
