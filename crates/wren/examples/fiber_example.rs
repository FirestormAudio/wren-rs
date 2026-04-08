// Example: Fibers and Concurrency

use wren::WrenVm;

fn main() {
    println!("=== Wren Fibers & Concurrency Example ===\n");

    let mut vm = WrenVm::new(|text| print!("{text}"));

    let result = vm.interpret("main", r#"
        // --- Basic Fiber ---
        System.print("--- Basic Fiber ---")

        var fiber = Fiber.new {
            System.print("  Fiber started")
            Fiber.yield()
            System.print("  Fiber resumed")
        }

        fiber.call()
        System.print("  Back in main")
        fiber.call()

        // --- Generator Pattern ---
        System.print("\n--- Generator ---")

        var counter = Fiber.new {
            var i = 1
            while (true) {
                Fiber.yield(i)
                i = i + 1
            }
        }

        System.print("  First five: %(counter.call()), %(counter.call()), %(counter.call()), %(counter.call()), %(counter.call())")

        // --- Fibonacci Sequence ---
        System.print("\n--- Fibonacci Sequence ---")
        var fibs = []
        var a = 0
        var b = 1
        for (i in 0...10) {
            fibs.add(a)
            var temp = a + b
            a = b
            b = temp
        }
        System.print("  First 10: %(fibs)")

        // --- Error Handling with Fiber.try ---
        System.print("\n--- Error Handling with Fiber ---")

        var risky = Fiber.new {
            System.print("  About to abort...")
            Fiber.abort("something went wrong")
        }

        var error = risky.try()
        System.print("  Caught error: %(error)")

        System.print("\nDone!")
    "#);

    match result {
        Ok(()) => println!("\n✓ Fiber example completed successfully!"),
        Err(e) => eprintln!("\n✗ Error: {e}"),
    }
}
