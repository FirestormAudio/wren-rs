//! Run a Wren file using the C-backend bytecode pipeline.
//!
//! Usage: cargo run -p wren-core --example run -- <file.wren>

use std::env;
use std::fs;
use std::process::ExitCode;

use wren_core::vm::CWrenVm;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: {} <file.wren>", args[0]);
        return ExitCode::FAILURE;
    }

    let path = &args[1];
    let source = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error reading {path}: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut vm = CWrenVm::new(|text| print!("{text}"));

    match vm.interpret("main", &source) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
