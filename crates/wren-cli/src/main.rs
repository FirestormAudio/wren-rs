//! # Wren CLI
//!
//! A command-line runner for the Wren programming language.
//!
//! ## Usage
//!
//! ```text
//! wren [--vm c|rust] [script.wren]
//! ```
//!
//! The CLI reads the given `.wren` file, compiles it with the Rust frontend,
//! and executes the resulting bytecode on the C Wren VM, or on the one in Rust.
//! Without a file, it starts an interactive session.
//!
//! ## Module loading
//!
//! Imports that start with `./` or `../` are resolved relative to the importing
//! file, and all others relative to the directory of the executing script.

use std::env;
use std::fs;
use std::process;

#[cfg(feature = "inspect")]
use wren_cli::parse_inspect;
use wren_cli::{Options, USAGE};
use wren_core::{modules, WrenError};

mod diagnostics;
mod repl;
mod vm;

fn main() {
    env_logger::init();

    let args: Vec<String> = env::args().collect();

    let options = Options::parse(&args).unwrap_or_else(|error| {
        eprint!("wren: {error}\n\n{USAGE}");
        process::exit(64); // EX_USAGE
    });
    if options.help {
        print!("{USAGE}");
        return;
    }

    #[cfg(feature = "inspect")]
    if let Some(port) = parse_inspect(&args) {
        match options.script {
            Some(path) => {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                println!("wren: waiting for debugger on {addr}");
                if let Err(e) = wren_dap::server::serve_tcp(addr, path, options.vm.into()) {
                    eprintln!("wren: inspect server error: {e}");
                    process::exit(70);
                }
                return;
            }
            None => {
                eprintln!("wren: --inspect requires a script path");
                process::exit(64);
            }
        }
    }

    let Some(file_path) = &options.script else {
        repl::Repl::new(options.vm).run();
        return;
    };

    // Read the script file
    let source = match fs::read(file_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            eprintln!("[{file_path} line 0] Error: Could not read file: {e}");
            process::exit(66); // EX_NOINPUT
        }
    };

    let module_name = modules::module_name(file_path);
    let mut vm = vm::create(options.vm, |text| print!("{text}"), &module_name);

    match vm.interpret(&module_name, &source) {
        Ok(()) => process::exit(0),
        Err(WrenError::Compile(error)) => {
            diagnostics::render_compile_error(&error);
            process::exit(65); // EX_DATAERR
        }
        Err(WrenError::Runtime(mut error)) => {
            for error in std::mem::take(&mut error.compile_errors) {
                diagnostics::render_compile_error(&error);
            }
            eprintln!("Runtime error: {error}");
            process::exit(70); // EX_SOFTWARE
        }
        Err(e) => {
            eprintln!("Error: {e}");
            process::exit(1);
        }
    }
}
