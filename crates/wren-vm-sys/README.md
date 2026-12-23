# wren-vm-sys

The VM of [Wren](https://wren.io), written in C, with raw Rust bindings.

This is what [`wren-core`](https://github.com/FirestormAudio/wren-rs) runs on.
Besides the C API of Wren, it has functions to build functions out of bytecode
and run them, because `wren-core` has its own compiler. With the `debug` feature,
it also calls a hook before each instruction.

Everything here is unsafe, and the functions that are not part of the C API of
Wren change without notice. Use `wren-core` or `wren` instead.

The C code of Wren is under the license in `LICENSE-WREN`.
