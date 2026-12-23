// wren-core shim — implementation
//
// This file uses internal C Wren VM APIs to construct ObjFn objects
// from pre-compiled bytecode and prepare them for execution via wrenCall().

#include "shim.h"
#include "wren_utils.h"

#include <stdio.h>
#include <string.h>

// MSVC compiles .c files in its legacy mode by default, where the C11 keyword
// `_Thread_local` is not recognized; it has always spelled the storage class
// `__declspec(thread)`.
#if defined(_MSC_VER)
  #define SHIM_THREAD_LOCAL __declspec(thread)
#else
  #define SHIM_THREAD_LOCAL _Thread_local
#endif

// ── Module management ──────────────────────────────────────────────────

ObjModule* shimGetOrCreateModule(WrenVM* vm, const char* name)
{
    // Build the module name as a Value.
    Value nameValue;
    if (name == NULL)
    {
        nameValue = NULL_VAL;
    }
    else
    {
        nameValue = wrenNewStringLength(vm, name, strlen(name));
    }

    wrenPushRoot(vm, AS_OBJ(nameValue));

    // Look up in vm->modules.
    Value existing = wrenMapGet(vm->modules, nameValue);

    if (!IS_UNDEFINED(existing))
    {
        wrenPopRoot(vm); // nameValue
        return AS_MODULE(existing);
    }

    // Create a new module.
    ObjString* nameStr = (name != NULL) ? AS_STRING(nameValue) : NULL;
    ObjModule* module = wrenNewModule(vm, nameStr);

    wrenPushRoot(vm, (Obj*)module);

    // Register in vm->modules.
    wrenMapSet(vm, vm->modules, nameValue, OBJ_VAL(module));

    // Import all core module variables into the new module.
    // The core module is stored with key NULL_VAL in vm->modules.
    Value coreValue = wrenMapGet(vm->modules, NULL_VAL);
    if (!IS_UNDEFINED(coreValue))
    {
        ObjModule* coreModule = AS_MODULE(coreValue);
        for (int i = 0; i < coreModule->variables.count; i++)
        {
            wrenDefineVariable(vm, module,
                               coreModule->variableNames.data[i]->value,
                               coreModule->variableNames.data[i]->length,
                               coreModule->variables.data[i], NULL);
        }
    }

    wrenPopRoot(vm); // module
    wrenPopRoot(vm); // nameValue
    return module;
}

// ── Function construction ──────────────────────────────────────────────

ObjFn* shimNewFunction(WrenVM* vm, ObjModule* module,
                       int maxSlots, int arity, int numUpvalues)
{
    ObjFn* fn = wrenNewFunction(vm, module, maxSlots);
    fn->arity = arity;
    fn->numUpvalues = numUpvalues;
    return fn;
}

void shimEmitBytes(WrenVM* vm, ObjFn* fn,
                   const unsigned char* bytes, int count)
{
    for (int i = 0; i < count; i++)
    {
        wrenByteBufferWrite(vm, &fn->code, bytes[i]);
    }
}

void shimSetFunctionName(WrenVM* vm, ObjFn* fn, const char* name, int length)
{
    wrenFunctionBindName(vm, fn, name, length);
}

void shimFillSourceLines(WrenVM* vm, ObjFn* fn, int line, int count)
{
    wrenIntBufferFill(vm, &fn->debug->sourceLines, line, count);
}

void shimSetSourceLines(WrenVM* vm, ObjFn* fn, const int* lines, int count)
{
    for (int i = 0; i < count; i++)
    {
        wrenIntBufferWrite(vm, &fn->debug->sourceLines, lines[i]);
    }
}

// ── Constant pool ──────────────────────────────────────────────────────

int shimAddNumConstant(WrenVM* vm, ObjFn* fn, double value)
{
    int index = fn->constants.count;
    wrenValueBufferWrite(vm, &fn->constants, NUM_VAL(value));
    return index;
}

int shimAddStringConstant(WrenVM* vm, ObjFn* fn,
                          const char* text, int length)
{
    int index = fn->constants.count;
    Value str = wrenNewStringLength(vm, text, length);
    wrenPushRoot(vm, AS_OBJ(str));
    wrenValueBufferWrite(vm, &fn->constants, str);
    wrenPopRoot(vm);
    return index;
}

int shimAddNullConstant(WrenVM* vm, ObjFn* fn)
{
    int index = fn->constants.count;
    wrenValueBufferWrite(vm, &fn->constants, NULL_VAL);
    return index;
}

int shimAddBoolConstant(WrenVM* vm, ObjFn* fn, int isTrue)
{
    int index = fn->constants.count;
    wrenValueBufferWrite(vm, &fn->constants, isTrue ? TRUE_VAL : FALSE_VAL);
    return index;
}

int shimAddFnConstant(WrenVM* vm, ObjFn* parentFn, ObjFn* childFn)
{
    int index = parentFn->constants.count;
    wrenPushRoot(vm, (Obj*)childFn);
    wrenValueBufferWrite(vm, &parentFn->constants, OBJ_VAL(childFn));
    wrenPopRoot(vm);
    return index;
}

// ── Module variables ───────────────────────────────────────────────────

int shimDefineVariable(WrenVM* vm, ObjModule* module,
                       const char* name, int length)
{
    Value value = NULL_VAL;
    int line = -1;
    int result = wrenDefineVariable(vm, module, name, (size_t)length, value, &line);

    // If already defined (result < 0), look up the existing index.
    if (result < 0) {
        result = wrenSymbolTableFind(&module->variableNames, name, (size_t)length);
    }
    return result;
}

int shimFindVariable(WrenVM* vm, ObjModule* module,
                     const char* name, int length)
{
    (void)vm;
    return wrenSymbolTableFind(&module->variableNames, name, (size_t)length);
}

const char* shimModuleName(ObjModule* module)
{
    return module->name != NULL ? module->name->value : "core";
}

int shimModuleVariableCount(ObjModule* module)
{
    return module->variables.count;
}

// ── Method symbols ─────────────────────────────────────────────────────

int shimEnsureMethodSymbol(WrenVM* vm, const char* signature, int length)
{
    return wrenSymbolTableEnsure(vm, &vm->methodNames,
                                signature, (size_t)length);
}

bool shimHasMethodSymbol(WrenVM* vm, const char* signature, size_t length)
{
    // Finding a symbol takes long.
    if (vm->methodNames.count <= MAX_METHODS) return true;
    int symbol = wrenSymbolTableFind(&vm->methodNames, signature, length);
    return symbol != -1 && symbol <= MAX_METHODS;
}

// ── Execution ──────────────────────────────────────────────────────────

WrenHandle* shimMakeClosureHandle(WrenVM* vm, ObjFn* fn)
{
    wrenPushRoot(vm, (Obj*)fn);
    ObjClosure* closure = wrenNewClosure(vm, fn);
    wrenPopRoot(vm); // fn
    return wrenMakeHandle(vm, OBJ_VAL(closure));
}

// shimRunClosure is defined in wren_vm.c (needs access to static runInterpreter)

// ── GC safety ──────────────────────────────────────────────────────────

void shimPushRoot(WrenVM* vm, ObjFn* fn)
{
    wrenPushRoot(vm, (Obj*)fn);
}

void shimPopRoot(WrenVM* vm)
{
    wrenPopRoot(vm);
}

// ── Replacements for wren_compiler.c ───────────────────────────────────
//
// The C compiler (wren_compiler.c, ~4000 lines) is no longer compiled.
// We provide the three symbols it exported:
//
//   wrenBindMethodCode  — real implementation (patches bytecode fixups)
//   wrenMarkCompiler     — stub (vm->compiler is always NULL)
//   wrenCompile          — calls the Rust compiler

// Returns the number of argument bytes following the opcode at [ip].
static int getByteCountForArguments(const uint8_t* bytecode,
                            const Value* constants, int ip)
{
    Code instruction = (Code)bytecode[ip];
    switch (instruction)
    {
        case CODE_NULL:
        case CODE_FALSE:
        case CODE_TRUE:
        case CODE_POP:
        case CODE_CLOSE_UPVALUE:
        case CODE_RETURN:
        case CODE_END:
        case CODE_LOAD_LOCAL_0:
        case CODE_LOAD_LOCAL_1:
        case CODE_LOAD_LOCAL_2:
        case CODE_LOAD_LOCAL_3:
        case CODE_LOAD_LOCAL_4:
        case CODE_LOAD_LOCAL_5:
        case CODE_LOAD_LOCAL_6:
        case CODE_LOAD_LOCAL_7:
        case CODE_LOAD_LOCAL_8:
        case CODE_CONSTRUCT:
        case CODE_FOREIGN_CONSTRUCT:
        case CODE_FOREIGN_CLASS:
        case CODE_END_MODULE:
        case CODE_END_CLASS:
            return 0;

        case CODE_LOAD_LOCAL:
        case CODE_STORE_LOCAL:
        case CODE_LOAD_UPVALUE:
        case CODE_STORE_UPVALUE:
        case CODE_LOAD_FIELD_THIS:
        case CODE_STORE_FIELD_THIS:
        case CODE_LOAD_FIELD:
        case CODE_STORE_FIELD:
        case CODE_CLASS:
            return 1;

        case CODE_CONSTANT:
        case CODE_LOAD_MODULE_VAR:
        case CODE_STORE_MODULE_VAR:
        case CODE_CALL_0:
        case CODE_CALL_1:
        case CODE_CALL_2:
        case CODE_CALL_3:
        case CODE_CALL_4:
        case CODE_CALL_5:
        case CODE_CALL_6:
        case CODE_CALL_7:
        case CODE_CALL_8:
        case CODE_CALL_9:
        case CODE_CALL_10:
        case CODE_CALL_11:
        case CODE_CALL_12:
        case CODE_CALL_13:
        case CODE_CALL_14:
        case CODE_CALL_15:
        case CODE_CALL_16:
        case CODE_JUMP:
        case CODE_LOOP:
        case CODE_JUMP_IF:
        case CODE_AND:
        case CODE_OR:
        case CODE_METHOD_INSTANCE:
        case CODE_METHOD_STATIC:
        case CODE_IMPORT_MODULE:
        case CODE_IMPORT_VARIABLE:
            return 2;

        case CODE_SUPER_0:
        case CODE_SUPER_1:
        case CODE_SUPER_2:
        case CODE_SUPER_3:
        case CODE_SUPER_4:
        case CODE_SUPER_5:
        case CODE_SUPER_6:
        case CODE_SUPER_7:
        case CODE_SUPER_8:
        case CODE_SUPER_9:
        case CODE_SUPER_10:
        case CODE_SUPER_11:
        case CODE_SUPER_12:
        case CODE_SUPER_13:
        case CODE_SUPER_14:
        case CODE_SUPER_15:
        case CODE_SUPER_16:
            return 4;

        case CODE_CLOSURE:
        {
            int constant = (bytecode[ip + 1] << 8) | bytecode[ip + 2];
            ObjFn* loadedFn = AS_FN(constants[constant]);
            return 2 + (loadedFn->numUpvalues * 2);
        }
    }

    // Should be unreachable for valid bytecode.
    return 0;
}

void wrenBindMethodCode(ObjClass* classObj, ObjFn* fn)
{
    int ip = 0;
    for (;;)
    {
        Code instruction = (Code)fn->code.data[ip];
        switch (instruction)
        {
            case CODE_LOAD_FIELD:
            case CODE_STORE_FIELD:
            case CODE_LOAD_FIELD_THIS:
            case CODE_STORE_FIELD_THIS:
                fn->code.data[ip + 1] += classObj->superclass->numFields;
                break;

            case CODE_SUPER_0:
            case CODE_SUPER_1:
            case CODE_SUPER_2:
            case CODE_SUPER_3:
            case CODE_SUPER_4:
            case CODE_SUPER_5:
            case CODE_SUPER_6:
            case CODE_SUPER_7:
            case CODE_SUPER_8:
            case CODE_SUPER_9:
            case CODE_SUPER_10:
            case CODE_SUPER_11:
            case CODE_SUPER_12:
            case CODE_SUPER_13:
            case CODE_SUPER_14:
            case CODE_SUPER_15:
            case CODE_SUPER_16:
            {
                int constant = (fn->code.data[ip + 3] << 8) | fn->code.data[ip + 4];
                fn->constants.data[constant] = OBJ_VAL(classObj->superclass);
                break;
            }

            case CODE_CLOSURE:
            {
                int constant = (fn->code.data[ip + 1] << 8) | fn->code.data[ip + 2];
                wrenBindMethodCode(classObj, AS_FN(fn->constants.data[constant]));
                break;
            }

            case CODE_END:
                return;

            default:
                break;
        }
        ip += 1 + getByteCountForArguments(fn->code.data, fn->constants.data, ip);
    }
}

void wrenMarkCompiler(WrenVM* vm, Compiler* compiler)
{
    // Stub — the Rust compiler is used instead, so vm->compiler is always
    // NULL and the GC guard `if (vm->compiler != NULL)` in wren_vm.c
    // prevents this from ever being called.
    (void)vm;
    (void)compiler;
}

static ShimCompileFn compileFn = NULL;

void shimSetCompileFn(ShimCompileFn fn)
{
    compileFn = fn;
}

static ShimCallForeignFn callForeignFn = NULL;

void shimSetCallForeignFn(ShimCallForeignFn fn)
{
    callForeignFn = fn;
}

void shimCallForeign(WrenVM* vm, WrenForeignMethodFn method)
{
    callForeignFn(vm, (const void*)method, vm->apiStack,
                  (int)(vm->fiber->stackTop - vm->apiStack));
}

ObjFn* wrenCompile(WrenVM* vm, ObjModule* module, const char* source,
                   bool isExpression, bool printErrors)
{
    return compileFn(vm, module, source, isExpression, printErrors);
}

// ── Host strings ───────────────────────────────────────────────────────

char* shimNewHostString(WrenVM* vm, const char* text, size_t length)
{
    // Go straight to the configured allocator: DEALLOCATE ends up there too,
    // and this way the call cannot trigger a collection.
    char* copy = (char*)vm->config.reallocateFn(NULL, length + 1,
                                                vm->config.userData);
    if (copy == NULL) return NULL;
    memcpy(copy, text, length);
    copy[length] = '\0';
    return copy;
}

// ── Typed foreign objects ──────────────────────────────────────────────

void shimTypedFinalizer(void* data)
{
    ((ShimForeignHeader*)data)->drop(data);
}

void shimFinalize(WrenVM* vm, WrenFinalizerFn finalizer, void* data)
{
    ShimUserData* user = (ShimUserData*)vm->config.userData;
    bool before = user->lent;
    user->lent = true;
    finalizer(data);
    user->lent = before;
}

// Whether [classObj] was bound with shimTypedFinalizer, which means that every
// instance of it starts with a ShimForeignHeader.
static bool isTypedForeignClass(WrenVM* vm, ObjClass* classObj)
{
    // Symbols keep their index, and finding one takes long.
    ShimUserData* data = (ShimUserData*)vm->config.userData;
    if (data->finalizeSymbol < 0)
    {
        data->finalizeSymbol =
            wrenSymbolTableFind(&vm->methodNames, "<finalize>", 10);
    }
    int symbol = data->finalizeSymbol;
    if (symbol < 0 || symbol >= classObj->methods.count) return false;

    Method* method = &classObj->methods.data[symbol];
    return method->type == METHOD_FOREIGN &&
           method->as.foreign == (WrenForeignMethodFn)shimTypedFinalizer;
}

bool shimSlotIsTypedClass(WrenVM* vm, int slot)
{
    Value value = vm->apiStack[slot];
    return IS_CLASS(value) && isTypedForeignClass(vm, AS_CLASS(value));
}

bool shimSlotIsMapKey(WrenVM* vm, int slot)
{
    return wrenMapIsValidKey(vm->apiStack[slot]);
}

int shimCallSlots(WrenVM* vm, WrenHandle* method)
{
    if (vm->fiber == NULL || vm->apiStack == NULL) return SHIM_CALL_NO_SLOTS;
    if (vm->fiber->numFrames != 0) return SHIM_CALL_REENTRANT;
    if (!IS_CLOSURE(method->value)) return SHIM_CALL_NOT_A_METHOD;

    // Call handles hold a function that wrenMakeCallHandle() makes, which is
    // not in a module. It has as many slots as the call needs.
    ObjFn* fn = AS_CLOSURE(method->value)->fn;
    return fn->module == NULL ? fn->maxSlots : SHIM_CALL_NOT_A_METHOD;
}

bool shimHasCallingModule(WrenVM* vm)
{
    ObjFiber* fiber = vm->fiber;
    return fiber->numFrames >= 2 &&
           fiber->frames[fiber->numFrames - 2].closure->fn->module != NULL;
}

// ── Values ─────────────────────────────────────────────────────────────

// The host passes values around as uint64_t.
typedef char ValuesAreNanTagged[WREN_NAN_TAGGING ? 1 : -1];

const uint64_t* shimSlots(WrenVM* vm)
{
    return vm->apiStack;
}

void shimTruncateSlots(WrenVM* vm, int count)
{
    if (count < wrenGetSlotCount(vm)) vm->fiber->stackTop = vm->apiStack + count;
}

uint64_t shimSlotValue(WrenVM* vm, int slot)
{
    return vm->apiStack[slot];
}

void shimSetSlotValue(WrenVM* vm, int slot, uint64_t value)
{
    vm->apiStack[slot] = value;
}

const char* shimValueString(uint64_t value, int* length)
{
    if (!IS_STRING(value)) return NULL;
    *length = (int)AS_STRING(value)->length;
    return AS_CSTRING(value);
}

bool shimValueList(uint64_t value, const uint64_t** elements, int* count)
{
    if (!IS_LIST(value)) return false;
    *elements = AS_LIST(value)->elements.data;
    *count = AS_LIST(value)->elements.count;
    return true;
}

bool shimValueMap(uint64_t value, const uint64_t** entries, int* capacity,
                  int* count)
{
    if (!IS_MAP(value)) return false;
    ObjMap* map = AS_MAP(value);
    *entries = (const uint64_t*)map->entries;
    *capacity = (int)map->capacity;
    *count = (int)map->count;
    return true;
}

bool shimValueIsFunction(uint64_t value)
{
    return IS_CLOSURE(value);
}

void* shimValueTypedForeign(WrenVM* vm, uint64_t value)
{
    if (!IS_FOREIGN(value)) return NULL;

    ObjForeign* foreign = AS_FOREIGN(value);
    return isTypedForeignClass(vm, foreign->obj.classObj) ? foreign->data : NULL;
}

WrenHandle* shimNewHandle(WrenVM* vm, uint64_t value)
{
    return wrenMakeHandle(vm, value);
}

uint64_t shimHandleValue(WrenHandle* handle)
{
    return handle->value;
}

uint64_t shimModuleVariable(ObjModule* module, int index)
{
    return module->variables.data[index];
}

// ── Debug inspection ───────────────────────────────────────────────────

int shimDebugFrameCount(ObjFiber* fiber)
{
    return fiber == NULL ? 0 : fiber->numFrames;
}

int shimDebugFrameLineAt(ObjFiber* fiber, int index, int offset)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return -1;
    ObjFn* fn = fiber->frames[index].closure->fn;
    if (offset < 0 || offset >= fn->code.count) return -1;
    return fn->debug->sourceLines.data[offset];
}

const char* shimDebugFrameName(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    const char* name = fiber->frames[index].closure->fn->debug->name;
    return name == NULL ? "" : name;
}

const void* shimDebugFrameFn(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return NULL;
    return (const void*)fiber->frames[index].closure->fn;
}

int shimDebugFrameIp(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return -1;
    CallFrame* frame = &fiber->frames[index];
    return (int)(frame->ip - frame->closure->fn->code.data);
}

const char* shimDebugRenderValue(WrenVM* vm, uint64_t value)
{
    static SHIM_THREAD_LOCAL char buf[256];
    Value v = (Value)value;
    if (IS_NULL(v))        snprintf(buf, sizeof buf, "null");
    else if (IS_BOOL(v))   snprintf(buf, sizeof buf, "%s", (v == TRUE_VAL) ? "true" : "false");
    else if (IS_NUM(v))    snprintf(buf, sizeof buf, "%.14g", AS_NUM(v));
    else if (IS_STRING(v)) snprintf(buf, sizeof buf, "\"%s\"", AS_CSTRING(v));
    else
    {
        ObjClass* cls = wrenGetClass(vm, v);
        const char* name = (cls != NULL && cls->name != NULL) ? cls->name->value : "object";
        snprintf(buf, sizeof buf, "[%s]", name);
    }
    return buf;
}

uint64_t shimDebugSlotValue(ObjFiber* fiber, int index, int slot)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return (uint64_t)NULL_VAL;
    CallFrame* frame = &fiber->frames[index];
    ObjFn* fn = frame->closure->fn;
    if (slot < 0 || slot >= fn->maxSlots) return (uint64_t)NULL_VAL;
    return (uint64_t)frame->stackStart[slot];
}

uint64_t shimDebugUpvalue(ObjFiber* fiber, int index, int upvalue)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return (uint64_t)NULL_VAL;
    ObjClosure* closure = fiber->frames[index].closure;
    if (upvalue < 0 || upvalue >= closure->fn->numUpvalues) return (uint64_t)NULL_VAL;
    return (uint64_t)*closure->upvalues[upvalue]->value;
}

// ── Value-kind + structured expansion ─────────────────────────────────────

// 0=leaf, 1=list, 2=map, 3=instance
int shimDebugValueKind(WrenVM* vm, uint64_t value)
{
    Value v = (Value)value;
    if (IS_LIST(v))     return 1;
    if (IS_MAP(v))      return 2;
    if (IS_INSTANCE(v)) return 3;
    (void)vm;
    return 0;
}

int shimDebugListLen(uint64_t value)
{
    return (int)AS_LIST((Value)value)->elements.count;
}

uint64_t shimDebugListAt(uint64_t value, int i)
{
    ObjList* list = AS_LIST((Value)value);
    if (i < 0 || i >= (int)list->elements.count) return (uint64_t)NULL_VAL;
    return (uint64_t)list->elements.data[i];
}

int shimDebugMapCapacity(uint64_t value)
{
    return (int)AS_MAP((Value)value)->capacity;
}

int shimDebugMapCount(uint64_t value)
{
    return (int)AS_MAP((Value)value)->count;
}

int shimDebugMapEntryInUse(uint64_t value, int i)
{
    ObjMap* map = AS_MAP((Value)value);
    if (i < 0 || i >= (int)map->capacity) return 0;
    return IS_UNDEFINED(map->entries[i].key) ? 0 : 1;
}

uint64_t shimDebugMapEntryKey(uint64_t value, int i)
{
    return (uint64_t)AS_MAP((Value)value)->entries[i].key;
}

uint64_t shimDebugMapEntryValue(uint64_t value, int i)
{
    return (uint64_t)AS_MAP((Value)value)->entries[i].value;
}

const char* shimDebugInstanceClassName(WrenVM* vm, uint64_t value)
{
    ObjClass* cls = wrenGetClass(vm, (Value)value);
    return (cls != NULL && cls->name != NULL) ? cls->name->value : "";
}

int shimDebugInstanceFieldCount(uint64_t value)
{
    return AS_INSTANCE((Value)value)->obj.classObj->numFields;
}

uint64_t shimDebugInstanceFieldAt(uint64_t value, int i)
{
    ObjInstance* inst = AS_INSTANCE((Value)value);
    if (i < 0 || i >= inst->obj.classObj->numFields) return (uint64_t)NULL_VAL;
    return (uint64_t)inst->fields[i];
}

int shimDebugModuleVarCount(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return 0;
    ObjModule* module = fiber->frames[index].closure->fn->module;
    return module == NULL ? 0 : (int)module->variables.count;
}

const char* shimDebugModuleVarName(ObjFiber* fiber, int index, int i)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || i < 0 || i >= (int)module->variableNames.count) return "";
    ObjString* name = module->variableNames.data[i];
    return name == NULL ? "" : name->value;
}

// Module name of the function at frame `index`. Returns "" for the core module
// (no name) or on error. Read-only; valid only while the VM is parked.
const char* shimDebugFrameModule(ObjFiber* fiber, int index)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return "";
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || module->name == NULL) return "";
    return module->name->value;
}

uint64_t shimDebugModuleVarValue(ObjFiber* fiber, int index, int i)
{
    if (fiber == NULL || index < 0 || index >= fiber->numFrames) return (uint64_t)NULL_VAL;
    ObjModule* module = fiber->frames[index].closure->fn->module;
    if (module == NULL || i < 0 || i >= (int)module->variables.count) return (uint64_t)NULL_VAL;
    return (uint64_t)module->variables.data[i];
}

// Returns the current fiber's pending error Value as an opaque handle, or
// NULL_VAL if none. Read-only; valid only while the VM is parked.
uint64_t shimDebugFiberError(ObjFiber* fiber)
{
    if (fiber == NULL) return (uint64_t)NULL_VAL;
    return (uint64_t)fiber->error;
}

// The caller fiber of `fiber` (the fiber suspended waiting on it), or NULL.
// Read-only; valid only while the VM is parked.
ObjFiber* shimDebugFiberCaller(ObjFiber* fiber)
{
    if (fiber == NULL) return NULL;
    return fiber->caller;
}

// Returns 1 if the current error would be caught by a `Fiber.try` somewhere in
// the caller chain (any fiber in FIBER_TRY state), 0 otherwise. Replicates the
// chain walk in runtimeError(). Read-only; valid only while parked.
int shimDebugFiberErrorIsCaught(ObjFiber* fiber)
{
    ObjFiber* current = fiber;
    while (current != NULL)
    {
        if (current->state == FIBER_TRY) return 1;
        current = current->caller;
    }
    return 0;
}

// ── Primitive-value extraction ─────────────────────────────────────────────

int    shimDebugValueIsNull(uint64_t value)   { return IS_NULL((Value)value) ? 1 : 0; }
int    shimDebugValueIsNum(uint64_t value)    { return IS_NUM((Value)value) ? 1 : 0; }
int    shimDebugValueIsBool(uint64_t value)   { return IS_BOOL((Value)value) ? 1 : 0; }
int    shimDebugValueIsString(uint64_t value) { return IS_STRING((Value)value) ? 1 : 0; }
double shimDebugValueAsNum(uint64_t value)    { return AS_NUM((Value)value); }
int    shimDebugValueAsBool(uint64_t value)   { return ((Value)value == TRUE_VAL) ? 1 : 0; }
const char* shimDebugValueAsCStr(uint64_t value) { return AS_CSTRING((Value)value); }
