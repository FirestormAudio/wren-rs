# wren-compiler

Compiles Wren source code to bytecode. It needs neither a VM nor the standard
library (`no_std` with `alloc`), and contains no unsafe code.

A VM implements `CompilationContext` to provide what the compiler has to share
with it: constants, method numbers and module variables.
