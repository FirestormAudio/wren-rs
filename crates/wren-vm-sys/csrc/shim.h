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

// Get the name of a module. The core module has none, and is called "core".
const char* shimModuleName(ObjModule* module);

// Get the number of variables in a module.
int shimModuleVariableCount(ObjModule* module);

// ── Method symbols ─────────────────────────────────────────────────────

// Intern a method signature in vm->methodNames. Returns its symbol index.
int shimEnsureMethodSymbol(WrenVM* vm, const char* signature, int length);

// Whether instructions can refer to the method, which wrenMakeCallHandle()
// requires. They only have 16 bits for it.
bool shimHasMethodSymbol(WrenVM* vm, const char* signature, size_t length);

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

// ── Host strings ───────────────────────────────────────────────────────

// Copy [text] into memory from the VM's allocator. The VM frees the string a
// module resolver returns, so that string has to be allocated this way.
char* shimNewHostString(WrenVM* vm, const char* text, size_t length);

// ── Typed foreign objects ──────────────────────────────────────────────

// Prefix of every foreign object whose class uses shimTypedFinalizer. The Rust
// side stores the value and its type identity after this field.
typedef struct
{
    void (*drop)(void* data);
} ShimForeignHeader;

// The finalizer shared by all typed foreign classes. It doubles as the marker
// that identifies such a class.
void shimTypedFinalizer(void* data);

// Whether [slot] holds a class bound with shimTypedFinalizer.
bool shimSlotIsTypedClass(WrenVM* vm, int slot);

// The start of the user data of each VM that has foreign objects.
typedef struct
{
    // The symbol of the finalizers, or -1 if it is not known yet.
    int finalizeSymbol;
    // Whether the host can't use the VM now, as in a finalizer.
    bool lent;
} ShimUserData;

// Call [finalizer]. build.rs makes wren_vm.c use this for all finalizers.
void shimFinalize(WrenVM* vm, WrenFinalizerFn finalizer, void* data);

// Whether the value in [slot] can be used as a key in a map.
bool shimSlotIsMapKey(WrenVM* vm, int slot);

// ── Values ─────────────────────────────────────────────────────────────
//
// A value that is not in a slot or a handle must be reachable from one.

// All slots. They move when more are created.
const uint64_t* shimSlots(WrenVM* vm);

// Remove all slots from [count] on.
void shimTruncateSlots(WrenVM* vm, int count);

uint64_t shimSlotValue(WrenVM* vm, int slot);
void shimSetSlotValue(WrenVM* vm, int slot, uint64_t value);

// The bytes of a string, or NULL if [value] isn't one.
const char* shimValueString(uint64_t value, uint32_t* length);

// Get the elements of a list. Returns false if [value] isn't one.
bool shimValueList(uint64_t value, const uint64_t** elements, int* count);

// Get the entries of a map, each of which is a key and a value. The key of an
// unused entry is undefined. Returns false if [value] isn't a map.
bool shimValueMap(uint64_t value, const uint64_t** entries, int* capacity,
                  int* count);

// Whether [value] is a function object.
bool shimValueIsFunction(uint64_t value);

// The data of a typed foreign object, or NULL if [value] isn't one.
void* shimValueTypedForeign(WrenVM* vm, uint64_t value);

WrenHandle* shimNewHandle(WrenVM* vm, uint64_t value);
uint64_t shimHandleValue(WrenHandle* handle);

// The module variable with the [index] that shimFindVariable() returned.
uint64_t shimModuleVariable(ObjModule* module, int index);

// ── Calls from the host ────────────────────────────────────────────────

#define SHIM_CALL_NO_SLOTS -1
#define SHIM_CALL_REENTRANT -2
#define SHIM_CALL_NOT_A_METHOD -3

// The number of slots wrenCall() needs for [method] (receiver included), or
// one of the SHIM_CALL_* codes if calling it now would be invalid.
int shimCallSlots(WrenVM* vm, WrenHandle* method);

// Whether the method that called the running foreign method was itself called
// from code in a module. The "meta" module compiles code for that module.
bool shimHasCallingModule(WrenVM* vm);

// ── Compiler callback ──────────────────────────────────────────────────

// Does the job of wrenCompile(), which is what the VM calls for imported
// modules and the "meta" module. Returns NULL if [source] has errors.
typedef ObjFn* (*ShimCompileFn)(WrenVM* vm, ObjModule* module,
                                const char* source, bool isExpression,
                                bool printErrors);

// Install the compiler. This is shared by all VMs, and has to be done before
// the first one is created.
void shimSetCompileFn(ShimCompileFn fn);

// ── Foreign method callback ────────────────────────────────────────────

// Calls a foreign method. Every WrenForeignMethodFn in the VM is really a
// pointer to data that only the host can interpret, which is passed as [method].
// [slots] are the [count] slots that it is called with.
typedef void (*ShimCallForeignFn)(WrenVM* vm, const void* method,
                                  const uint64_t* slots, int count);

// Install the function that calls foreign methods. Like the compiler, this has
// to be done before the first VM is created.
void shimSetCallForeignFn(ShimCallForeignFn fn);

// Call [method]. build.rs makes wren_vm.c use this for all foreign calls.
void shimCallForeign(WrenVM* vm, WrenForeignMethodFn method);

// ── Debug inspection ───────────────────────────────────────────────────

// Number of active call frames in [fiber].
int shimDebugFrameCount(ObjFiber* fiber);

// Source line of the instruction at byte [offset] of frame [index]'s function,
// or -1.
int shimDebugFrameLineAt(ObjFiber* fiber, int index, int offset);

// Debug name of frame [index]'s function (never NULL; "" if unavailable).
const char* shimDebugFrameName(ObjFiber* fiber, int index);

// Module name of the function at frame [index] ("" for core or on error).
const char* shimDebugFrameModule(ObjFiber* fiber, int index);

// The ObjFn* backing frame [index] (as an opaque pointer / registry key), or NULL.
const void* shimDebugFrameFn(ObjFiber* fiber, int index);

// Byte offset of frame [index]'s current instruction within its bytecode, or -1.
int shimDebugFrameIp(ObjFiber* fiber, int index);

// Render an arbitrary Wren Value (passed as its opaque uint64_t handle) to a
// string. The result points into a thread-local buffer valid until the next
// call on this thread. The VM must be parked (not executing) while the handle
// is used; Rust must never dereference the u64 directly.
const char* shimDebugRenderValue(WrenVM* vm, uint64_t value);

// Return the raw Value (as an opaque uint64_t handle) from frame [index]'s
// local slot [slot]. Returns NULL_VAL if any argument is out of bounds.
// The handle is valid only while the VM is parked.
uint64_t shimDebugSlotValue(ObjFiber* fiber, int index, int slot);

// The value of variable [upvalue] of an outer function that frame [index]'s
// function uses. Returns NULL_VAL if any argument is out of bounds.
uint64_t shimDebugUpvalue(ObjFiber* fiber, int index, int upvalue);

// ── Value-kind classification and structured expansion ─────────────────────
//
// Returns 0=leaf, 1=list, 2=map, 3=instance.
int shimDebugValueKind(WrenVM* vm, uint64_t value);

// List: element count and indexed element access.
int      shimDebugListLen(uint64_t value);
uint64_t shimDebugListAt(uint64_t value, int i);

// Map: allocated capacity, live entry count, and per-slot access.
// Entries with IS_UNDEFINED key are empty or tombstones and must be skipped.
int      shimDebugMapCapacity(uint64_t value);
int      shimDebugMapCount(uint64_t value);
int      shimDebugMapEntryInUse(uint64_t value, int i);
uint64_t shimDebugMapEntryKey(uint64_t value, int i);
uint64_t shimDebugMapEntryValue(uint64_t value, int i);

// Instance: class name, field count, and indexed field access.
const char* shimDebugInstanceClassName(WrenVM* vm, uint64_t value);
int         shimDebugInstanceFieldCount(uint64_t value);
uint64_t    shimDebugInstanceFieldAt(uint64_t value, int i);

// Number of module-level variables in the module bound to frame [index].
int shimDebugModuleVarCount(ObjFiber* fiber, int index);

// Name of module variable [i] in the module bound to frame [index], or "".
const char* shimDebugModuleVarName(ObjFiber* fiber, int index, int i);

// Value (opaque uint64_t handle) of module variable [i] in the module bound
// to frame [index]. Returns NULL_VAL if any argument is out of bounds.
uint64_t shimDebugModuleVarValue(ObjFiber* fiber, int index, int i);

// Returns the current fiber's pending error Value as an opaque handle, or
// NULL_VAL if none. Read-only; valid only while the VM is parked.
uint64_t shimDebugFiberError(ObjFiber* fiber);

// Returns 1 if the current error would be caught by a `Fiber.try` somewhere in
// the caller chain (any fiber in FIBER_TRY state), 0 otherwise. Replicates the
// chain walk in runtimeError(). Read-only; valid only while parked.
int shimDebugFiberErrorIsCaught(ObjFiber* fiber);

// The caller fiber of `fiber` (the fiber suspended waiting on it), or NULL.
// Read-only; valid only while the VM is parked.
ObjFiber* shimDebugFiberCaller(ObjFiber* fiber);

// ── Primitive-value extraction ─────────────────────────────────────────────
//
// These shims expose IS_* / AS_* macros through the FFI boundary so Rust can
// inspect and extract primitive values from opaque u64 handles without ever
// dereferencing the NaN-tagged payload itself.

// Type tests (return 1 if true, 0 if false).
int    shimDebugValueIsNull(uint64_t value);
int    shimDebugValueIsNum(uint64_t value);
int    shimDebugValueIsBool(uint64_t value);
int    shimDebugValueIsString(uint64_t value);

// Value extractors.
double      shimDebugValueAsNum(uint64_t value);
int         shimDebugValueAsBool(uint64_t value);
const char* shimDebugValueAsCStr(uint64_t value);

#endif // SHIM_H
