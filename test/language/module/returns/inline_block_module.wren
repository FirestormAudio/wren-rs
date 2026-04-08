// nontest
// Guard class with return inside inline if-bodies, used by inline_block_from_import.wren

class Guard {
  static clamp(x, lo, hi) {
    if (x < lo) { return lo }
    if (x > hi) { return hi }
    return x
  }
}
