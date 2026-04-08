// Foreign method example
// This demonstrates how to bind Rust functions to Wren classes

class Counter {
    construct new() {}
    foreign increment(amount)
    foreign value
}

System.print("Creating counter...")
var counter = Counter.new()

System.print("Getting value...")
System.print(counter.value)  // Should print 42 (from our demo foreign method)

System.print("Incrementing...")
var result = counter.increment(5)
System.print(result)  // Should print 5 (amount we added)

System.print("Done!")

