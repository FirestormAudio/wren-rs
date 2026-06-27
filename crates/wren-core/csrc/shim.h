// wren-core shim — thin C layer that exposes internal C Wren VM APIs
// for constructing and executing pre-compiled bytecode from Rust.

#ifndef SHIM_H
#define SHIM_H

#include "wren.h"
#include "wren_compiler.h"
#include "wren_vm.h"
#include "wren_value.h"

// ── Module management ──────────────────────────────────────────────────

// Get or create a module by name. If [name] is NULL, gets the main module.
// The module is registered in vm->modules and core variables are imported.
ObjModule* shimGetOrCreateModule(WrenVM* vm, const char* name);

// ── Function construction ──────────────────────────────────────────────

// Create an empty ObjFn bound to [module] with the given parameters.
ObjFn* shimNewFunction(WrenVM* vm, ObjModule* module,
                       int maxSlots, int arity, int numUpvalues);

// Bulk-append raw bytecode bytes to fn->code.
void shimEmitBytes(WrenVM* vm, ObjFn* fn,
                   const unsigned char* bytes, int count);

// Set debug function name.
void shimSetFunctionName(WrenVM* vm, ObjFn* fn, const char* name, int length);

// Fill source line debug info (one entry per bytecode byte).
void shimFillSourceLines(WrenVM* vm, ObjFn* fn, int line, int count);

// Append [count] source-line entries from [lines] to fn->debug->sourceLines.
void shimSetSourceLines(WrenVM* vm, ObjFn* fn, const int* lines, int count);

// ── Constant pool ──────────────────────────────────────────────────────

// Add a number constant to fn->constants. Returns its index.
int shimAddNumConstant(WrenVM* vm, ObjFn* fn, double value);

// Add a string constant. Returns its index.
int shimAddStringConstant(WrenVM* vm, ObjFn* fn,
                          const char* text, int length);

// Add a null constant. Returns its index.
int shimAddNullConstant(WrenVM* vm, ObjFn* fn);

// Add a bool constant. Returns its index.
int shimAddBoolConstant(WrenVM* vm, ObjFn* fn, int isTrue);

// Add an ObjFn as a constant (for nested closures). Returns its index.
int shimAddFnConstant(WrenVM* vm, ObjFn* parentFn, ObjFn* childFn);

// ── Module variables ───────────────────────────────────────────────────

// Define a module-level variable with a null value. Returns its index.
// If the variable already exists, returns the existing index.
int shimDefineVariable(WrenVM* vm, ObjModule* module,
                       const char* name, int length);

// Find a module-level variable by name. Returns -1 if not found.
int shimFindVariable(WrenVM* vm, ObjModule* module,
                     const char* name, int length);

// Get the number of variables in a module.
int shimModuleVariableCount(ObjModule* module);

// ── Method symbols ─────────────────────────────────────────────────────

// Intern a method signature in vm->methodNames. Returns its symbol index.
int shimEnsureMethodSymbol(WrenVM* vm, const char* signature, int length);

// ── Execution ──────────────────────────────────────────────────────────

// Create a WrenHandle* wrapping an ObjClosure for the given ObjFn.
// The handle can be used with wrenCall().
WrenHandle* shimMakeClosureHandle(WrenVM* vm, ObjFn* fn);

// Execute a pre-compiled ObjFn on a new fiber (like wrenInterpret).
// Unlike wrenCall(), this correctly positions stackStart at the base
// of the stack so local slot 0 is the receiver.
// Defined in wren_vm.c (needs access to static runInterpreter).
WrenInterpretResult shimRunClosure(WrenVM* vm, ObjFn* fn);

// ── GC safety ──────────────────────────────────────────────────────────

void shimPushRoot(WrenVM* vm, ObjFn* fn);
void shimPopRoot(WrenVM* vm);

// ── Compile-module callback ────────────────────────────────────────────

// Install a Rust-side compile callback that replaces the C compiler for
// imported modules at runtime.  Defined in the build-time-patched wren_vm.c.
void shimSetCompileModuleFn(
    ObjFn* (*fn)(WrenVM* vm, ObjModule* module, const char* source));

// ── Debug inspection ───────────────────────────────────────────────────

// Source line for the top frame's current instruction pointer, or -1.
int shimDebugCurrentLine(ObjFiber* fiber);

// Number of active call frames in [fiber].
int shimDebugFrameCount(ObjFiber* fiber);

// Source line for frame [index]'s current instruction pointer, or -1.
int shimDebugFrameLine(ObjFiber* fiber, int index);

// Debug name of frame [index]'s function (never NULL; "" if unavailable).
const char* shimDebugFrameName(ObjFiber* fiber, int index);

// The ObjFn* backing frame [index] (as an opaque pointer / registry key), or NULL.
const void* shimDebugFrameFn(ObjFiber* fiber, int index);

// Byte offset of frame [index]'s current instruction within its bytecode, or -1.
int shimDebugFrameIp(ObjFiber* fiber, int index);

// Render the value in frame [index]'s local slot [slot] to a string. The result
// points into a thread-local buffer valid until the next call on this thread.
const char* shimDebugRenderSlot(WrenVM* vm, ObjFiber* fiber, int index, int slot);

#endif // SHIM_H
