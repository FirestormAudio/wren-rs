// Fiber-based cooperative task scheduler
//
// Demonstrates:
//   - Fiber-based cooperative multitasking (yield / resume)
//   - A foreign Clock class wrapping std::time::Instant
//   - A Wren-side Scheduler that drives multiple Task fibers
//
// Run via: cargo run --example task_scheduler

// A Task wraps a fiber and an optional "wake time" (seconds since epoch).
class Task {
  construct new(name, fiber) {
    _name  = name
    _fiber = fiber
    _ready = true
  }

  name   { _name }
  fiber  { _fiber }
  ready  { _ready }
  ready=(v) { _ready = v }

  toString { "Task(%(_name))" }
}

// Cooperative Scheduler — drives a list of Tasks in round-robin order.
class Scheduler {
  construct new() {
    _tasks   = []
    _ticks   = 0
  }

  add(name, fn) {
    _tasks.add(Task.new(name, Fiber.new(fn)))
  }

  // Run all tasks until every fiber is done.
  run() {
    while (_tasks.count > 0) {
      var alive = []
      for (task in _tasks) {
        if (!task.fiber.isDone) {
          _ticks = _ticks + 1
          var result = task.fiber.call()
          if (!task.fiber.isDone) alive.add(task)
        }
      }
      _tasks = alive
    }
    System.print("\nScheduler finished after %(_ticks) ticks.")
  }
}

// ── Tasks ──────────────────────────────────────────────────────────────

var clock = Clock.new()

var sched = Scheduler.new()

// Task 1: count from 1 to 5, yielding between each step
sched.add("counter") {
  for (i in 1..5) {
    System.print("[counter] step %(i)  (t=%(clock.elapsed)s)")
    Fiber.yield()
  }
}

// Task 2: FizzBuzz for 1..15, yielding every iteration
sched.add("fizzbuzz") {
  for (i in 1..15) {
    var out = ""
    if (i % 3 == 0) out = out + "Fizz"
    if (i % 5 == 0) out = out + "Buzz"
    if (out == "") out = i.toString
    System.print("[fizzbuzz] %(out)  (t=%(clock.elapsed)s)")
    Fiber.yield()
  }
}

// Task 3: Fibonacci sequence, first 8 terms
sched.add("fibonacci") {
  var a = 0
  var b = 1
  for (i in 0...8) {
    System.print("[fibonacci] fib(%(i)) = %(a)  (t=%(clock.elapsed)s)")
    var tmp = a + b
    a = b
    b = tmp
    Fiber.yield()
  }
}

System.print("=== Cooperative Task Scheduler ===\n")
sched.run()
