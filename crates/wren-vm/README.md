# wren-vm

A VM for Wren in Rust, without unsafe code, that also works without the standard
library (`no_std` with `alloc`).

It is an experiment. The C VM in `wren-core` is complete, faster, and the default.
