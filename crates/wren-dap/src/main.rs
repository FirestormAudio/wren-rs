use std::io::{stdin, stdout, BufReader};
use std::process::ExitCode;

use wren_dap::server::{run, ServerMode};
use wren_dap::VmKind;

const USAGE: &str = "\
Usage: wren-dap [--vm <c|rust>]

A debug adapter that talks over the standard input and output. The program to debug
comes from the `launch` request.

Options:
  --vm <c|rust>   The VM that runs the program: the one in C, which is the default, or
                  the one in Rust. The argument `vm` of the `launch` request
                  overrides it.
  --help          Show this help.
";

fn main() -> ExitCode {
    let vm = match parse(std::env::args().skip(1)) {
        Ok(Some(vm)) => vm,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprint!("wren-dap: {error}\n\n{USAGE}");
            return ExitCode::from(64);
        }
    };
    let reader = BufReader::new(stdin().lock());
    run(reader, stdout(), ServerMode::Launch, vm);
    ExitCode::SUCCESS
}

/// The VM to use, or `None` if the help is asked for.
fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<VmKind>, String> {
    let mut vm = VmKind::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" => return Ok(None),
            "--vm" => vm = args.next().ok_or("--vm requires a value")?.parse()?,
            _ => match arg.strip_prefix("--vm=") {
                Some(name) => vm = name.parse()?,
                None => return Err(format!("unknown argument '{arg}'")),
            },
        }
    }
    Ok(Some(vm))
}
