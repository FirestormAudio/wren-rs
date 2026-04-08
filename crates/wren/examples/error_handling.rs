// Example: Error Handling

use wren::CBackendError;
use wren::WrenVm;

fn main() {
    println!("=== Wren Error Handling Example ===\n");

    // --- Compile Error ---
    println!("--- Compile Error ---");
    {
        let mut vm = WrenVm::new(|text| print!("{text}"));

        let result = vm.interpret(
            "main",
            r#"
            // This has a syntax error — missing closing paren
            System.print("hello"
        "#,
        );

        match result {
            Ok(()) => println!("  Unexpected success"),
            Err(CBackendError::CompileError { diagnostics, .. }) => {
                for diag in &diagnostics {
                    println!("  Caught compile error: {}", diag.message);
                }
            }
            Err(e) => println!("  Other error: {e}"),
        }
    }

    // --- Runtime Error ---
    println!("\n--- Runtime Error ---");
    {
        let mut vm = WrenVm::new(|text| print!("{text}"));

        let result = vm.interpret(
            "main",
            r#"
            // Calling a method that doesn't exist
            var x = "hello"
            x.nonExistentMethod()
        "#,
        );

        match result {
            Ok(()) => println!("  Unexpected success"),
            Err(CBackendError::RuntimeError(msg)) => {
                println!("  Caught runtime error: {msg}");
            }
            Err(e) => println!("  Other error: {e}"),
        }
    }

    // --- Fiber.abort() Error ---
    println!("\n--- Fiber.abort() Error ---");
    {
        let mut vm = WrenVm::new(|text| print!("{text}"));

        let result = vm.interpret(
            "main",
            r#"
            Fiber.abort("intentional error from Wren")
        "#,
        );

        match result {
            Ok(()) => println!("  Unexpected success"),
            Err(CBackendError::RuntimeError(msg)) => {
                println!("  Caught abort: {msg}");
            }
            Err(e) => println!("  Other error: {e}"),
        }
    }

    // --- Catching Errors in Wren with Fiber.try ---
    println!("\n--- In-Wren Error Handling (Fiber.try) ---");
    {
        let mut vm = WrenVm::new(|text| print!("{text}"));

        let result = vm.interpret(
            "main",
            r#"
            var fiber = Fiber.new {
                Fiber.abort("caught this in Wren")
            }

            var error = fiber.try()
            System.print("Error caught in Wren: %(error)")

            var good = Fiber.new {
                System.print("This fiber succeeds")
            }

            var noError = good.try()
            System.print("Error from good fiber: %(noError)")
        "#,
        );

        match result {
            Ok(()) => println!("  Script completed without Rust-level error"),
            Err(e) => eprintln!("  Error: {e}"),
        }
    }

    // --- Successful Execution ---
    println!("\n--- Successful Execution ---");
    {
        let mut vm = WrenVm::new(|text| print!("{text}"));

        let result = vm.interpret(
            "main",
            r#"
            System.print("Everything worked!")
        "#,
        );

        match result {
            Ok(()) => println!("  Success!"),
            Err(e) => eprintln!("  Error: {e}"),
        }
    }

    println!("\n✓ Error handling example completed!");
}
