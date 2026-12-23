//! The VMs that can run a program under the debugger.

use std::cell::RefCell;
use std::rc::Rc;
use std::str::FromStr;

use wren_core::vm::{CWrenVm, DebugHook, FrameInfo, NewLine, Program, Resume, ValueKind};
use wren_vm::debugger::{Debugger, Event, Fiber, Flow, Frame, Paused};
use wren_vm::{CompileError, Kind, List, Map, Value};

/// Which VM runs the program.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VmKind {
    /// The VM in C, of the crate `wren-core`.
    #[default]
    C,
    /// The VM in Rust, of the crate `wren-vm`.
    Rust,
}

impl FromStr for VmKind {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        match name {
            "c" => Ok(Self::C),
            "rust" => Ok(Self::Rust),
            _ => Err(format!("unknown VM '{name}', expected 'c' or 'rust'")),
        }
    }
}

/// A VM with a debugger, which loads imported modules from files. The debug session
/// ends when this is dropped.
pub(crate) trait DebuggedVm {
    /// Run a module. Returns the text of the error if it fails.
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), String>;
}

impl VmKind {
    /// Create a VM for running the module `program`.
    pub(crate) fn create(
        self,
        write: impl Fn(&str) + 'static,
        program: &str,
        hook: DebugHook,
    ) -> Box<dyn DebuggedVm> {
        match self {
            Self::C => {
                let mut vm = CWrenVm::with_files(write, program);
                vm.attach_debugger(hook);
                Box::new(CVm(vm))
            }
            Self::Rust => {
                let compile_errors = Rc::default();
                let errors: Rc<RefCell<Vec<CompileError>>> = Rc::clone(&compile_errors);
                let mut vm = wren_vm::Vm::new(wren_vm::Config {
                    compile_error: Box::new(move |error| errors.borrow_mut().push(error.clone())),
                    ..wren_vm::Config::with_files(write, program)
                });
                vm.attach_debugger(Box::new(Hook(hook)));
                Box::new(RustVm { vm, compile_errors })
            }
        }
    }
}

struct CVm(CWrenVm);

impl DebuggedVm for CVm {
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), String> {
        let result = self.0.interpret(module, source);
        result.map_err(|error| error.to_string())
    }
}

impl Drop for CVm {
    fn drop(&mut self) {
        self.0.detach_debugger();
    }
}

struct RustVm {
    vm: wren_vm::Vm,
    /// Errors in imported modules.
    compile_errors: Rc<RefCell<Vec<CompileError>>>,
}

impl DebuggedVm for RustVm {
    fn interpret(&mut self, module: &str, source: &str) -> Result<(), String> {
        let result = self.vm.interpret(module, source);
        let compile_errors = self.compile_errors.take();
        result.map_err(|error| {
            let errors = compile_errors.iter().map(|error| format!("{error}\n"));
            errors.collect::<String>() + &error.to_string()
        })
    }
}

/// Passes the events of the Rust VM on.
struct Hook(DebugHook);

impl Debugger for Hook {
    fn event(&mut self, event: Event, paused: &Paused<'_>) -> Flow {
        let program = RustProgram(paused);
        let resume = match event {
            Event::Line { is_entry, is_step } => {
                let at = NewLine {
                    module: paused.module(),
                    line: paused.line() as i32,
                    entered: is_entry.then(|| paused.frame().function()),
                    stepped: is_step,
                };
                self.0.line(&program, at)
            }
            Event::Error { is_caught } => self.0.error(&program, is_caught),
            _ => None,
        };
        match resume {
            None => Flow::Pass,
            Some(Resume::Continue) => Flow::Continue,
            Some(Resume::StepIn) => Flow::StepIn,
            Some(Resume::StepOver) => Flow::StepOver,
            Some(Resume::StepOut) => Flow::StepOut,
        }
    }
}

/// How many calls of a fiber are shown, starting with the innermost one. Before an
/// endless recursion fails, there are a million.
const MAX_FRAMES: usize = 10_000;

/// Lets the debugger look at a program in the Rust VM.
struct RustProgram<'a>(&'a Paused<'a>);

fn owned<'a>(variables: impl Iterator<Item = (&'a str, Value<'a>)>) -> Vec<(String, Value<'a>)> {
    variables
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

impl<'a> Program for RustProgram<'a> {
    type Fiber = Fiber<'a>;
    type Frame = Frame<'a>;
    type Value = Value<'a>;

    fn fibers(&self) -> Vec<Fiber<'a>> {
        self.0.fibers().collect()
    }

    fn frames(&self, fiber: Fiber<'a>) -> Vec<(Frame<'a>, FrameInfo)> {
        let info = |frame: Frame<'_>| FrameInfo {
            name: frame.function().to_string(),
            line: frame.line() as i32,
            module: frame.module().to_string(),
            id: 0,
        };
        let frames = fiber.frames().take(MAX_FRAMES);
        frames.map(|frame| (frame, info(frame))).collect()
    }

    fn top_frame(&self) -> Frame<'a> {
        self.0.frame()
    }

    fn locals(&self, frame: Frame<'a>) -> Vec<(String, Value<'a>)> {
        let upvalues = frame.upvalues().filter(|(name, _)| *name != "this");
        owned(frame.locals().chain(upvalues))
    }

    fn module_variables(&self, frame: Frame<'a>) -> Vec<(String, Value<'a>)> {
        owned(frame.module_variables())
    }

    fn receiver(&self, frame: Frame<'a>) -> Value<'a> {
        frame.receiver()
    }

    fn error(&self) -> Option<Value<'a>> {
        self.0.error()
    }

    fn kind(&self, value: Value<'a>) -> ValueKind {
        match value.kind() {
            Kind::Null => ValueKind::Null,
            Kind::Bool => ValueKind::Bool(value.get() == Some(true)),
            Kind::Num => ValueKind::Num(value.get().unwrap_or_default()),
            Kind::String => {
                let bytes: &[u8] = value.get().unwrap_or_default();
                ValueKind::String(String::from_utf8_lossy(bytes).into_owned())
            }
            Kind::List => ValueKind::List(value.get().map_or(0, List::len)),
            Kind::Map => ValueKind::Map(value.get().map_or(0, Map::len)),
            _ => match self.0.fields(value).len() {
                0 => ValueKind::Other,
                count => ValueKind::Instance(count),
            },
        }
    }

    fn children(&self, value: Value<'a>) -> Vec<(String, Value<'a>)> {
        if let Some(list) = value.get::<List<'a>>() {
            let elements = list.iter().enumerate();
            return elements
                .map(|(index, element)| (format!("[{index}]"), element))
                .collect();
        }
        if let Some(map) = value.get::<Map<'a>>() {
            let entries = map.iter();
            return entries
                .map(|(key, value)| (self.render(key), value))
                .collect();
        }
        let fields = self.0.fields(value).enumerate();
        let name = |(index, name): (usize, Option<&str>)| {
            name.map_or_else(|| format!("field {index}"), str::to_string)
        };
        fields
            .map(|(index, (field, value))| (name((index, field)), value))
            .collect()
    }

    fn render(&self, value: Value<'a>) -> String {
        wren_core::vm::render_primitive(&self.kind(value))
            .unwrap_or_else(|| format!("[{}]", self.0.class_name(value)))
    }
}
