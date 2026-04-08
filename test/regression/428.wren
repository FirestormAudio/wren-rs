// This was crashing the compiler with an out of bounds memory access.

// expect error line 5
Fiber.new {
     isDone ["", àààààààààààààààààààààààààààààààààààààààààààààààààà
