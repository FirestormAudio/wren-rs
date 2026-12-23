//! Loading modules from files.

use alloc::boxed::Box;
use alloc::string::String;
use std::sync::OnceLock;
use std::time::Instant;

use wren_syntax::modules;

use crate::vm::Config;

impl Config {
    /// A configuration for running the module `program` from a file: imports load
    /// other files, and `System.clock` works.
    ///
    /// See [`wren_syntax::modules`] for how the module has to be named, and which
    /// files imports refer to. `write` receives what scripts print, with other
    /// characters in place of invalid UTF-8.
    ///
    /// ```no_run
    /// use wren_vm::{Config, Vm};
    ///
    /// let source = std::fs::read_to_string("game/main.wren")?;
    /// let mut vm = Vm::new(Config::with_files(|text| print!("{text}"), "./game/main"));
    /// vm.interpret("./game/main", &source)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn with_files(mut write: impl FnMut(&str) + 'static, program: &str) -> Self {
        let program = String::from(program);
        clock();
        Self {
            write: Box::new(move |text| write(&String::from_utf8_lossy(text))),
            resolve_module: Some(Box::new(move |importer, name| {
                Some(modules::resolve_import(&program, importer, name))
            })),
            load_module: Some(Box::new(|module| {
                // Files don't replace the modules of the VM.
                let is_file = !modules::BUILT_IN.contains(&module);
                is_file.then(|| std::fs::read_to_string(modules::module_file(module)).ok())?
            })),
            clock,
            ..Self::default()
        }
    }
}

/// Seconds since the first call.
fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
