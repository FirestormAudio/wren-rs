#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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

// The modules after the script. Each is a character 1, the name, a line break, and
// the source.
static const char* modules;

static void freeSource(WrenVM* vm, const char* name, WrenLoadModuleResult result)
{
    (void)vm;
    (void)name;
    free((void*)result.source);
}

static WrenLoadModuleResult load(WrenVM* vm, const char* name)
{
    (void)vm;
    WrenLoadModuleResult result = {0};
    size_t length = strlen(name);
    for (const char* module = modules; module; module = strchr(module, 1))
    {
        module++;
        if (strncmp(module, name, length) != 0 || module[length] != '\n') continue;
        const char* start = module + length + 1;
        size_t size = strcspn(start, "\1");
        char* source = malloc(size + 1);
        memcpy(source, start, size);
        source[size] = 0;
        result.source = source;
        result.onComplete = freeSource;
        break;
    }
    return result;
}

int runReference(const char* source)
{
    modules = strchr(source, 1);
    WrenConfiguration config;
    wrenInitConfiguration(&config);
    config.writeFn = write;
    config.errorFn = error;
    config.loadModuleFn = load;

    WrenVM* vm = wrenNewVM(&config);
    char* script = malloc(strlen(source) + 1);
    strcpy(script, source);
    script[strcspn(script, "\1")] = 0;
    WrenInterpretResult result = wrenInterpret(vm, "main", script);
    free(script);
    wrenFreeVM(vm);
    fflush(stdout);
    return result == WREN_RESULT_SUCCESS ? 0 : 1;
}
