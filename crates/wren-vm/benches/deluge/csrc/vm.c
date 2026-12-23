// Upstream's wren_vm.c, with its own tracing of garbage collections turned on
// and redirected to `bench_collection`. It is two calls per collection.

#include <stdbool.h>
#include <stdio.h>

#include "wren_common.h"
#undef WREN_DEBUG_TRACE_GC
#define WREN_DEBUG_TRACE_GC 1

void bench_collection(bool starts);

static int trace(const char* format, ...)
{
  bench_collection(format[0] == '-');
  return 0;
}

#define printf trace
#include "wren_vm.c"
