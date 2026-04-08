// Conway's Game of Life
//
// Demonstrates: classes, 2D list manipulation, loops, conditional logic,
// string interpolation, and pure Wren computation.
//
// Run via: cargo run --example game_of_life

class Grid {
  construct new(rows, cols) {
    _rows = rows
    _cols = cols
    _cells = List.filled(rows * cols, false)
  }

  rows { _rows }
  cols { _cols }

  set(row, col, alive) {
    _cells[row * _cols + col] = alive
  }

  get(row, col) {
    if (row < 0 || row >= _rows || col < 0 || col >= _cols) return false
    return _cells[row * _cols + col]
  }

  countNeighbors(row, col) {
    var count = 0
    for (dr in -1..1) {
      for (dc in -1..1) {
        if (dr != 0 || dc != 0) {
          if (get(row + dr, col + dc)) count = count + 1
        }
      }
    }
    return count
  }

  step() {
    var next = List.filled(_rows * _cols, false)
    for (r in 0..._rows) {
      for (c in 0..._cols) {
        var alive = get(r, c)
        var n = countNeighbors(r, c)
        next[r * _cols + c] = (alive && (n == 2 || n == 3)) || (!alive && n == 3)
      }
    }
    _cells = next
  }

  toString {
    var s = ""
    for (r in 0..._rows) {
      for (c in 0..._cols) {
        s = s + (get(r, c) ? "#" : ".")
      }
      if (r < _rows - 1) s = s + "\n"
    }
    return s
  }

  population {
    var count = 0
    for (cell in _cells) {
      if (cell) count = count + 1
    }
    return count
  }
}

// --- Patterns ---

// Glider: moves diagonally across the grid
var glider = Grid.new(12, 20)
glider.set(0, 1, true)
glider.set(1, 2, true)
glider.set(2, 0, true)
glider.set(2, 1, true)
glider.set(2, 2, true)

System.print("=== Glider (12 steps) ===")
System.print("Generation 0  [pop: %(glider.population)]")
System.print(glider.toString)

for (gen in 1..12) {
  glider.step()
  if (gen == 4 || gen == 8 || gen == 12) {
    System.print("\nGeneration %(gen)  [pop: %(glider.population)]")
    System.print(glider.toString)
  }
}

// Blinker: period-2 oscillator
var blinker = Grid.new(5, 7)
blinker.set(2, 2, true)
blinker.set(2, 3, true)
blinker.set(2, 4, true)

System.print("\n=== Blinker oscillator (4 steps) ===")
for (gen in 0..4) {
  System.print("Generation %(gen):")
  System.print(blinker.toString)
  System.print("")
  if (gen < 4) blinker.step()
}

// Toad: another period-2 oscillator
var toad = Grid.new(6, 8)
toad.set(2, 2, true)
toad.set(2, 3, true)
toad.set(2, 4, true)
toad.set(3, 1, true)
toad.set(3, 2, true)
toad.set(3, 3, true)

System.print("=== Toad oscillator (4 steps) ===")
for (gen in 0..4) {
  System.print("Generation %(gen):")
  System.print(toad.toString)
  System.print("")
  if (gen < 4) toad.step()
}
