// Fibers — Wren's concurrency primitive
//
// Fibers are lightweight coroutines that can be suspended and resumed.
// They're perfect for generators, cooperative multitasking, and more.

// --- Basic fiber ---
System.print("=== Basic Fiber ===")

var fiber = Fiber.new {
  System.print("  Step 1")
  Fiber.yield()
  System.print("  Step 2")
  Fiber.yield()
  System.print("  Step 3")
}

fiber.call()   // Step 1
fiber.call()   // Step 2
fiber.call()   // Step 3

// --- Generator ---
System.print("\n=== Range Generator ===")

var range = Fiber.new {|start|
  var i = start
  while (true) {
    Fiber.yield(i)
    i = i + 1
  }
}

// Generate numbers starting from 10
var nums = []
for (i in 0...5) {
  nums.add(range.call(10))
}
System.print("Generated: %(nums)")

// --- State Machine ---
System.print("\n=== Traffic Light State Machine ===")

var trafficLight = Fiber.new {
  while (true) {
    Fiber.yield("🟢 Green")
    Fiber.yield("🟡 Yellow")
    Fiber.yield("🔴 Red")
  }
}

for (i in 0...6) {
  System.print("  %(trafficLight.call())")
}

// --- Error handling with try ---
System.print("\n=== Error Handling ===")

var dangerous = Fiber.new {
  System.print("  Doing something risky...")
  Fiber.abort("Oops! Something broke.")
}

var error = dangerous.try()
System.print("  Caught: %(error)")

// A safe fiber returns null
var safe = Fiber.new {
  System.print("  All good here!")
}

var result = safe.try()
System.print("  Error: %(result)")

// --- Cooperative Multitasking ---
System.print("\n=== Cooperative Tasks ===")

class Task {
  construct new(name, steps) {
    _name = name
    _fiber = Fiber.new {
      for (step in steps) {
        System.print("  [%(_name)] %(step)")
        Fiber.yield()
      }
    }
  }

  name { _name }
  isDone { _fiber.isDone }

  step() {
    if (!_fiber.isDone) _fiber.call()
  }
}

var tasks = [
  Task.new("Download", ["Connecting...", "Downloading...", "Done!"]),
  Task.new("Compile",  ["Parsing...", "Compiling...", "Linking...", "Done!"]),
  Task.new("Deploy",   ["Uploading...", "Done!"])
]

// Round-robin scheduler
while (true) {
  var allDone = true
  for (task in tasks) {
    if (!task.isDone) {
      task.step()
      allDone = false
    }
  }
  if (allDone) break
}

System.print("\nAll tasks completed!")
