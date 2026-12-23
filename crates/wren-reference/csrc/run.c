#include <stdio.h>

#include "wren.h"

static void write(WrenVM* vm, const char* text)
{
    (void)vm;
    fputs(text, stdout);
}

// Runtime errors go to stdout, so that they are compared as well.
static void error(WrenVM* vm, WrenErrorType type, const char* module, int line,
                  const char* message)
{
    (void)vm;
    if (type == WREN_ERROR_RUNTIME) printf("runtime error: %s\n", message);
    if (type == WREN_ERROR_COMPILE) printf("compile error in line %d\n", line);
    fprintf(stderr, "[%s line %d] %s\n", module ? module : "?", line, message);
}

int runReference(const char* source)
{
    WrenConfiguration config;
    wrenInitConfiguration(&config);
    config.writeFn = write;
    config.errorFn = error;

    WrenVM* vm = wrenNewVM(&config);
    WrenInterpretResult result = wrenInterpret(vm, "main", source);
    wrenFreeVM(vm);
    fflush(stdout);
    return result == WREN_RESULT_SUCCESS ? 0 : 1;
}
