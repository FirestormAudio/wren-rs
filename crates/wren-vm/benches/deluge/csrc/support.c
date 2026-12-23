// What newlib needs from the system. The VM allocates through its configuration,
// so only `sprintf` uses this memory.

#include <stddef.h>

static unsigned char arena[64 * 1024] __attribute__((aligned(16)));
static size_t used = 0;

void* _sbrk(ptrdiff_t increment)
{
  if (increment < 0 ? (size_t)-increment > used
                    : (size_t)increment > sizeof(arena) - used)
  {
    return (void*)-1;
  }
  void* previous = arena + used;
  used += increment;
  return previous;
}

// Named by newlib's unwind tables, never called.
int __aeabi_unwind_cpp_pr0(void) { return 0; }
int __aeabi_unwind_cpp_pr1(void) { return 0; }
int __aeabi_unwind_cpp_pr2(void) { return 0; }
