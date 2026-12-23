//! # Wren CLI
//!
//! A command-line runner for the Wren programming language.
//!
//! ## Usage
//!
//! ```text
//! wren <script.wren>
//! ```
//!
//! The CLI reads the given `.wren` file, compiles it with the Rust frontend,
//! and executes the resulting bytecode on the C Wren VM.
//!
//! ## Module loading
//!
//! Imports are resolved relative to the directory of the executing script.

use std::env;
use std::fs;
use std::path::Path;
use std::process;

#[cfg(feature = "inspect")]
use wren_cli::parse_inspect;
use wren_core::vm::CWrenVm;
use wren_core::WrenError;

mod diagnostics;
mod repl;

/// Normalize a path by resolving . and .. components
fn normalize_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').collect();
    let mut result = Vec::new();

    for part in parts {
        match part {
            "." | "" => {}
            ".." => {
                if !result.is_empty() && result.last() != Some(&"..") {
                    result.pop();
                } else if !path.starts_with('/') {
                    result.push("..");
                }
            }
            _ => {
                result.push(part);
            }
        }
    }

    let normalized = result.join("/");

    if normalized.is_empty() {
        ".".to_string()
    } else if path.starts_with('/') {
        format!("/{normalized}")
    } else if normalized.len() >= 2
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
    {
        normalized
    } else if !normalized.starts_with("..") {
        format!("./{normalized}")
    } else {
        normalized
    }
}

fn main() {
    env_logger::init();

    let args: Vec<String> = env::args().collect();

    // No arguments → launch interactive REPL.
    if args.len() < 2 {
        repl::Repl::new().run();
        return;
    }

    #[cfg(feature = "inspect")]
    if let Some(port) = parse_inspect(&args) {
        // The script path is the first non-flag argument.
        let script = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();
        match script {
            Some(path) => {
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                println!("wren: waiting for debugger on {addr}");
                if let Err(e) = wren_dap::server::serve_tcp(addr, path) {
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

    let file_path = &args[1];

    // Read the script file
    let source = match fs::read(file_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            eprintln!("[{file_path} line 0] Error: Could not read file: {e}");
            process::exit(66); // EX_NOINPUT
        }
    };

    // Create VM with module resolution and output
    let mut vm = CWrenVm::with_modules(
        |text| print!("{text}"),
        move |importer: &str, name: &str| {
            let importer_dir = Path::new(importer)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or(".");

            if name.starts_with("./") || name.starts_with("../") {
                let resolved = Path::new(importer_dir)
                    .join(name)
                    .to_str()
                    .unwrap_or(name)
                    .to_string();
                Some(normalize_path(&resolved))
            } else {
                Some(name.to_string())
            }
        },
        |module_name: &str| {
            let module_path = format!("{module_name}.wren");
            fs::read_to_string(&module_path).ok()
        },
    );

    // Normalize module name
    let module_name = {
        let normalized = file_path.replace('\\', "/");
        let without_ext = normalized.strip_suffix(".wren").unwrap_or(&normalized);
        if without_ext.starts_with("./")
            || without_ext.starts_with("../")
            || without_ext.starts_with('/')
            || (without_ext.len() >= 2
                && without_ext.as_bytes()[0].is_ascii_alphabetic()
                && without_ext.as_bytes()[1] == b':')
        {
            without_ext.to_string()
        } else {
            format!("./{without_ext}")
        }
    };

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
