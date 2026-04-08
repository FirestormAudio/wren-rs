// REPL prelude — loaded into the VM before the interactive loop starts.
//
// Defines helper utilities available in every REPL session:
//   inspect(value) — pretty-print any value with its type
//   help()         — list available globals and built-ins

class Inspect {
  static run(value) {
    if (value == null) {
      System.print("null")
    } else if (value is Bool) {
      System.print("Bool: %(value)")
    } else if (value is Num) {
      System.print("Num: %(value)")
    } else if (value is String) {
      System.print("String: \"%(value)\"")
    } else if (value is List) {
      System.print("List(%(value.count)): %(value)")
    } else if (value is Map) {
      System.print("Map(%(value.count)): %(value)")
    } else if (value is Fiber) {
      System.print("Fiber: done=%(value.isDone)")
    } else if (value is Class) {
      System.print("Class: %(value)")
    } else if (value is Fn) {
      System.print("Fn: <function>")
    } else {
      System.print("Object: %(value)")
    }
  }
}

var inspect = Fn.new { |value| Inspect.run(value) }

var help = Fn.new {
  System.print("=== Wren REPL ===")
  System.print("")
  System.print("Built-in globals:")
  System.print("  System            — I/O and meta")
  System.print("  Num               — 64-bit float (Num.pi, Num.tau, ...)")
  System.print("  String            — immutable UTF-8 strings")
  System.print("  List              — dynamic arrays  e.g. [1,2,3]")
  System.print("  Map               — hash maps       e.g. {\"a\": 1}")
  System.print("  Fiber             — coroutines")
  System.print("  Bool, Null, Class, Fn, Range")
  System.print("")
  System.print("REPL helpers (defined in repl_demo.wren):")
  System.print("  inspect.call(v)   — pretty-print value with type")
  System.print("  help.call()       — this message")
  System.print("")
  System.print("Type Ctrl-D or Ctrl-C to quit.")
}
