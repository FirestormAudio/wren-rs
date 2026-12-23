//! The VMs that can run scripts.

use std::cell::RefCell;
use std::rc::Rc;

use wren_cli::VmKind;
use wren_core::error::{RuntimeError, StackFrame};
use wren_core::vm::CWrenVm;
use wren_core::{CompileError, WrenError};

/// A VM that loads imported modules from files.
pub trait Interpreter {
    /// Run code in a module. Its variables stay for the next call.
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), WrenError>;
}

/// Create a VM for running the module `program`. `write` receives what it prints.
pub fn create(kind: VmKind, write: impl Fn(&str) + 'static, program: &str) -> Box<dyn Interpreter> {
    match kind {
        VmKind::C => Box::new(CWrenVm::with_files(write, program)),
        VmKind::Rust => {
            let compile_errors = Rc::default();
            let errors: Rc<RefCell<Vec<CompileError>>> = Rc::clone(&compile_errors);
            let vm = wren_vm::Vm::new(wren_vm::Config {
                compile_error: Box::new(move |error| errors.borrow_mut().push(error.clone())),
                ..wren_vm::Config::with_files(write, program)
            });
            Box::new(RustVm { vm, compile_errors })
        }
    }
}

impl Interpreter for CWrenVm {
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), WrenError> {
        self.interpret(module, source)
    }
}

struct RustVm {
    vm: wren_vm::Vm,
    /// Errors in code that a script imports, or compiles with the module `meta`.
    compile_errors: Rc<RefCell<Vec<CompileError>>>,
}

impl Interpreter for RustVm {
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), WrenError> {
        let result = self.vm.interpret(module, source);
        let compile_errors = self.compile_errors.take();
        let error = match result {
            Ok(()) => {
                // Like in the C VM.
                for error in compile_errors {
                    log::error!("{error}");
                }
                return Ok(());
            }
            Err(error) => error,
        };
        Err(match error {
            wren_vm::Error::Compile(error) => WrenError::Compile(error),
            wren_vm::Error::Runtime(error) => WrenError::Runtime(RuntimeError {
                message: error.message,
                trace: error.trace.into_iter().map(stack_frame).collect(),
                omitted: error.omitted,
                compile_errors,
            }),
            error => WrenError::Foreign(error.to_string()),
        })
    }
}

fn stack_frame(frame: wren_vm::StackFrame) -> StackFrame {
    StackFrame {
        module: frame.module,
        line: frame.line,
        function: frame.function,
    }
}
