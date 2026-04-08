// return inside the one-liner body of an if/while/for — these have no
// newline between '{' and 'return', triggering the expression-body path
// in parse_block_body().

class Guard {
  static clamp(x, lo, hi) {
    if (x < lo) { return lo }
    if (x > hi) { return hi }
    return x
  }
}

System.print(Guard.clamp(3, 1, 5))   // expect: 3
System.print(Guard.clamp(-2, 0, 10)) // expect: 0
System.print(Guard.clamp(99, 0, 10)) // expect: 10
