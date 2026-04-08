// Functional Programming Patterns
//
// Wren supports closures, higher-order functions, and functional
// programming patterns through its block syntax and Fn class.

// --- Closures ---
System.print("=== Closures ===")

var makeCounter = Fn.new {
  var count = 0
  return Fn.new {
    count = count + 1
    return count
  }
}

var counter = makeCounter.call()
System.print("Count: %(counter.call()), %(counter.call()), %(counter.call())")

// --- Higher-order functions on lists ---
System.print("\n=== List Operations ===")

var numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
System.print("Numbers: %(numbers)")

// Map
var doubled = numbers.map {|n| n * 2 }.toList
System.print("Doubled: %(doubled)")

// Where (filter)
var evens = numbers.where {|n| n % 2 == 0 }.toList
System.print("Evens:   %(evens)")

// Reduce
var sum = numbers.reduce {|acc, n| acc + n }
System.print("Sum:     %(sum)")

// Chaining
var result = numbers
  .where {|n| n % 2 == 1 }   // odds
  .map {|n| n * n }           // squared
  .toList
System.print("Odd squares: %(result)")

// --- Composition ---
System.print("\n=== Function Composition ===")

var compose = Fn.new {|f, g|
  return Fn.new {|x| f.call(g.call(x)) }
}

var addOne   = Fn.new {|x| x + 1 }
var double   = Fn.new {|x| x * 2 }
var addThenDouble = compose.call(double, addOne)

System.print("addOne(3) = %(addOne.call(3))")
System.print("double(3) = %(double.call(3))")
System.print("addThenDouble(3) = %(addThenDouble.call(3))")

// --- Memoization ---
System.print("\n=== Memoization ===")

class Memoize {
  construct new(fn) {
    _fn = fn
    _cache = {}
  }

  call(arg) {
    if (!_cache.containsKey(arg)) {
      _cache[arg] = _fn.call(arg)
    }
    return _cache[arg]
  }
}

// Define fib variable first, then assign so it can self-reference
var fib
fib = Memoize.new(Fn.new {|n|
  if (n <= 1) return n
  return fib.call(n - 1) + fib.call(n - 2)
})

var fibs = (0...15).map {|n| fib.call(n) }.toList
System.print("Fibonacci: %(fibs)")

// --- Pipeline ---
System.print("\n=== Pipeline ===")

var words = ["hello", "WORLD", "Wren", "is", "FUN"]
System.print("Words: %(words)")

// Sort by lowercase, then format
var sorted = words.toList
sorted.sort {|a, b| a.bytes[0] < b.bytes[0] }
System.print("Sorted: %(sorted)")

var lengths = words.map {|w| "%(w)(%(w.count))" }.toList
System.print("Lengths: %(lengths)")
