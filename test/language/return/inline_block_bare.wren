// Bare `return` (no value) inside an inline `{ return }` block body.
// Without the fix, return_statement tried to parse `}` as an expression.

class Guard {
  static earlyReturn(x) {
    if (x < 0) { return }
    return x * 2
  }
}

System.print(Guard.earlyReturn(5))  // expect: 10
System.print(Guard.earlyReturn(-1)) // expect: null
