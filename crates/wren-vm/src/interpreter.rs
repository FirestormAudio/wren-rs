//! Runs bytecode.

use crate::error::Error;
use crate::vm::{Config, Vm};

impl Vm {
    /// Create a VM.
    pub fn new(config: Config) -> Self {
        Self::bare(config)
    }

    /// Compile and run source code in a module, which is created if it does not
    /// exist yet.
    pub fn interpret(&mut self, _module: &str, _source: &str) -> Result<(), Error> {
        unimplemented!("the interpreter")
    }
}
