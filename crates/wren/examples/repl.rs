// Example: Interactive REPL
//
// Demonstrates:
//   - Persistent WrenVm state across multiple interpret() calls
//   - Error recovery: CompileError and RuntimeError are printed then discarded
//   - Loading a Wren prelude (repl_demo.wren) before entering the loop
//   - Reading from stdin line-by-line

use std::io::{self, BufRead, Write};

use wren::prelude::CBackendError;
use wren::WrenVm;

fn main() {
    let prelude = include_str!("../../../examples/repl_demo.wren");

    let mut vm = WrenVm::new(|text| {
        print!("{text}");
        // Flush after each write so output appears immediately.
        let _ = io::stdout().flush();
    });

    // Load the prelude — defines `inspect` and `help`.
    if let Err(e) = vm.interpret("main", prelude) {
        eprintln!("Failed to load REPL prelude: {e:?}");
        return;
    }

    eprintln!("Wren REPL — type `help.call()` for help, Ctrl-D to quit.\n");

    let stdin = io::stdin();
    let mut line_num = 0u32;

    for line in stdin.lock().lines() {
        let Ok(input) = line else { break };
        let trimmed = input.trim();
        if trimmed.is_empty() {
            continue;
        }

        line_num += 1;
        // Use a unique module name per line so redeclarations of `var` don't
        // conflict with previous ones (each line is its own module scope).
        let module = format!("repl_{line_num}");

        match vm.interpret(&module, trimmed) {
            Ok(()) => {}
            Err(CBackendError::CompileError { message, .. }) => {
                eprintln!("Compile error: {message}");
            }
            Err(CBackendError::RuntimeError(msg)) => {
                eprintln!("Runtime error: {msg}");
            }
            Err(e) => {
                eprintln!("Error: {e:?}");
            }
        }

        // Prompt for next input.
        eprint!("> ");
        let _ = io::stderr().flush();
    }

    eprintln!("\nBye!");
}
