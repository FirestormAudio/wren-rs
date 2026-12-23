//! Runs a Wren file, like upstream's `wren_test`.
//!
//! Usage: `cargo run --release -p wren-vm --example run -- [--stats] <file.wren>`
//!
//! Imported modules are loaded from files, relative to the script. The file `-` is
//! the standard input. `--stats` prints how the script used
//! memory. The exit code is 65 if the script does not compile, and 70 if it
//! failed while running.

use std::cell::RefCell;
use std::io::{BufWriter, Read, Write};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use wren_syntax::modules;
use wren_vm::{Config, Error, Vm};

fn main() -> ExitCode {
    let mut show_stats = false;
    let mut path = None;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--stats" => show_stats = true,
            _ if path.is_none() => path = Some(argument),
            _ => return usage(),
        }
    }
    let Some(path) = path else { return usage() };
    let source = match read(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("Could not read \"{path}\": {error}");
            return ExitCode::from(66);
        }
    };

    let output = Rc::new(RefCell::new(BufWriter::new(std::io::stdout())));
    let written = output.clone();
    let program = match path.as_str() {
        "-" => "main".into(),
        _ => modules::module_name(&path),
    };
    let main = program.clone();
    clock();
    let mut vm = Vm::new(Config {
        // A closed pipe is not the script's problem.
        write: Box::new(move |text| drop(written.borrow_mut().write_all(text))),
        resolve_module: Box::new(move |importer, name| {
            Some(modules::resolve_import(&program, importer, name))
        }),
        load_module: Box::new(|name| {
            // Files don't replace the modules of the VM.
            let is_file = !modules::BUILT_IN.contains(&name);
            is_file.then(|| read(&modules::module_file(name)).ok())?
        }),
        compile_error: Box::new(|error| eprintln!("{error}")),
        clock,
        time_collections: show_stats,
        ..Config::default()
    });
    let result = vm.interpret(&main, &source);
    drop(output.borrow_mut().flush());

    if show_stats {
        let stats = vm.stats();
        eprintln!(
            "peak heap: {} bytes, collections: {}, total pause: {:.3} ms, longest pause: {:.3} ms",
            stats.peak_heap_size,
            stats.collections,
            stats.total_pause * 1e3,
            stats.longest_pause * 1e3
        );
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(match error {
                Error::Compile(_) => 65,
                Error::Runtime(_) => 70,
            })
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("Usage: run [--stats] <file.wren>");
    ExitCode::from(64)
}

/// Invalid UTF-8 becomes a character that is not valid in Wren code either.
fn read(path: &str) -> std::io::Result<String> {
    let mut source = Vec::new();
    if path == "-" {
        std::io::stdin().read_to_end(&mut source)?;
    } else {
        source = std::fs::read(path)?;
    }
    Ok(String::from_utf8_lossy(&source).into_owned())
}

/// Seconds since the first call.
fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
