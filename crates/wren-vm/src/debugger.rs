//! Following a program line by line, and looking at it while it is stopped.
//!
//! ```
//! use std::{cell::RefCell, rc::Rc};
//! use wren_vm::debugger::{Debugger, Event, Flow, Paused};
//! use wren_vm::{Config, Error, Vm};
//!
//! /// Writes down the variables of each function at a breakpoint in line 3.
//! struct Printer(Rc<RefCell<Vec<String>>>);
//!
//! impl Debugger for Printer {
//!     fn event(&mut self, event: Event, paused: &Paused<'_>) -> Flow {
//!         if !matches!(event, Event::Line { .. }) || paused.line() != 3 {
//!             return Flow::Pass;
//!         }
//!         for fiber in paused.fibers() {
//!             for frame in fiber.frames() {
//!                 let mut text = format!("{} line {}:", frame.function(), frame.line());
//!                 for (name, value) in frame.locals() {
//!                     text += &format!(" {name}={value:?}");
//!                 }
//!                 self.0.borrow_mut().push(text);
//!             }
//!         }
//!         Flow::Continue // `Flow::StepOver` would stop again at the next line.
//!     }
//! }
//!
//! let printed = Rc::default();
//! let mut vm = Vm::new(Config::default());
//! vm.attach_debugger(Box::new(Printer(Rc::clone(&printed))));
//! vm.interpret("main", "var area = Fn.new {|width, height|
//!     var size = width * height
//!     return size
//! }
//! area.call(2, 3)")?;
//! assert_eq!(*printed.borrow(), ["<block> line 3: width=2 height=3 size=6", "(script) line 5:"]);
//! # Ok::<(), Error>(())
//! ```

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::bytecode::{op, Word};
use crate::fibers::{Fiber as RawFiber, Invoked, State};
use crate::heap::{Class, Closure, Instance, Upvalue};
use crate::host::Value;
use crate::interpreter::Frame as RawFrame;
use crate::value::{Id, Value as Raw};
use crate::vm::{Raised, Vm};
use crate::watch::NO_LINE_YET;

/// Follows a program. See [`Vm::attach_debugger`].
pub trait Debugger {
    /// Something happened. The program continues when this returns, so it can wait
    /// here for the user.
    ///
    /// What `paused` shows is only borrowed. The program can't change meanwhile, but
    /// neither can this call Wren.
    fn event(&mut self, event: Event, paused: &Paused<'_>) -> Flow;
}

/// What a [`Debugger`] is told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Another line of the source code is about to run, or the next iteration of a
    /// loop in the same line. This is where to check for breakpoints. Lines of
    /// built-in classes are left out.
    Line {
        /// The function was just called, and this is its first line.
        is_entry: bool,
        /// The step that the last [`Flow`] asked for ends here.
        is_step: bool,
    },
    /// A fiber fails. Nothing has been undone yet.
    Error {
        /// Whether there is a `Fiber.try` that catches it. If Rust code called the
        /// function, that can also handle the error, or pass on another one.
        is_caught: bool,
    },
}

/// How a program continues. The debugger gets an event for each line in any case.
/// Steps only decide which of them have `is_step` set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The debugger did not stop here. If a step is in progress, it goes on.
    Pass,
    /// Without a step.
    Continue,
    /// To the next line, whichever that is.
    StepIn,
    /// To the next line that is not in a function called from here.
    StepOver,
    /// To the next line after this function returned.
    StepOut,
}

/// The part of a step that is left.
enum Step {
    Any,
    /// To a line where at most this many functions run.
    MaxDepth(usize),
}

/// What the VM knows about the debugger.
#[derive(Default)]
pub(crate) struct Debugging {
    debugger: Option<Box<dyn Debugger>>,
    step: Option<Step>,
    /// See [`Vm::repeat`].
    is_repeating: bool,
}

impl Debugging {
    #[inline(always)]
    pub(crate) fn is_attached(&self) -> bool {
        self.debugger.is_some()
    }
}

/// The names of the variables of a function.
#[derive(Clone)]
pub(crate) struct Names {
    pub(crate) locals: Vec<LocalName>,
    pub(crate) upvalues: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct LocalName {
    pub(crate) name: String,
    /// Its stack slot in the frame of the function.
    pub(crate) slot: u32,
    /// The instructions it exists for, counted from the start of the function.
    pub(crate) scope: Range<u32>,
}

impl Names {
    /// The memory it uses.
    pub(crate) fn size(&self) -> usize {
        let locals = self.locals.iter().map(|local| local.name.capacity());
        let upvalues = self.upvalues.iter().map(String::capacity);
        size_of::<Self>()
            + self.locals.capacity() * size_of::<LocalName>()
            + self.upvalues.capacity() * size_of::<String>()
            + locals.chain(upvalues).sum::<usize>()
    }
}

impl Vm {
    /// Let a debugger follow all code that runs from now on. It replaces the one that
    /// was attached before.
    ///
    /// Attach it before loading the code, or set
    /// [`Config::debug_info`](crate::Config::debug_info). In other code that was loaded
    /// before, it does not know the names of local variables and fields, and methods
    /// that only get or set a field have no lines.
    pub fn attach_debugger(&mut self, debugger: Box<dyn Debugger>) {
        self.host.watch.debugging = Debugging {
            debugger: Some(debugger),
            ..Debugging::default()
        };
    }

    /// Run without a debugger from now on. Returns the one that was attached.
    pub fn detach_debugger(&mut self) -> Option<Box<dyn Debugger>> {
        core::mem::take(&mut self.host.watch.debugging).debugger
    }

    /// The line that a function ran last, if it continues at `ip`.
    #[inline]
    pub(crate) fn line_before(&mut self, closure: Id<Closure>, ip: usize) -> u32 {
        if core::mem::take(&mut self.host.watch.debugging.is_repeating) {
            return self.program.lines[ip];
        }
        let function = self.heap.closure(closure).function;
        if ip == self.functions[function.0 as usize].start as usize {
            NO_LINE_YET
        } else {
            self.program.lines[ip - 1]
        }
    }

    /// The next instruction to run is one that failed because of too little memory. The
    /// debugger already knows about its line.
    pub(crate) fn repeat(&mut self) {
        self.host.watch.debugging.is_repeating = true;
    }

    /// Whether the debugger wants to know if the line of this instruction is another
    /// one than before.
    #[inline(always)]
    pub(crate) fn is_new_line(&self, word: Word, ip: usize) -> bool {
        // The jump back belongs to the iteration that starts after it.
        self.is_debugged() && word.op() != op::LOOP && self.program.lines[ip] != 0
    }

    /// Tell the debugger that the line at `here` is about to run. Never fails.
    #[inline(never)]
    pub(crate) fn debug_line(&mut self, here: RawFrame, before: u32) -> Result<(), Raised> {
        let module = self.module_of(here.closure);
        if self.program.modules[module].name.is_some() {
            let top = Position::at(here);
            let is_entry = before == NO_LINE_YET;
            self.debug(top, |is_step| Event::Line { is_entry, is_step });
        }
        Ok(())
    }

    /// Tell the debugger about the error in [`Vm::error`], before it ends the fiber.
    pub(crate) fn debug_error(&mut self) {
        // The debugger knows about the error of a call if a foreign method passes it on.
        if !self.is_debugged() || !self.host.trace.0.is_empty() {
            return;
        }
        // There is none if there was no memory for the stack of a fiber.
        let Some(here) = self.failed else {
            return;
        };
        let fibers = self.fiber_chain();
        let mut fibers = fibers.iter().map(|&id| self.heap.fiber(id));
        let is_caught = fibers.any(|fiber| fiber.invoked == Invoked::Try);
        let top = Position::after(here);
        self.debug(top, |_| Event::Error { is_caught });
    }

    /// Tell the debugger about an event. `event` gets whether a step ends.
    fn debug(&mut self, top: Position, event: impl FnOnce(bool) -> Event) {
        let Some(mut debugger) = self.host.watch.debugging.debugger.take() else {
            return;
        };
        let paused = Paused { vm: self, top };
        let step = &self.host.watch.debugging.step;
        let event = event(match step {
            None => false,
            Some(Step::Any) => true,
            Some(Step::MaxDepth(depth)) => paused.depth() <= *depth,
        });
        let flow = debugger.event(event, &paused);
        let step = match flow {
            Flow::Pass => None,
            Flow::Continue => Some(None),
            Flow::StepIn => Some(Some(Step::Any)),
            Flow::StepOver => Some(Some(Step::MaxDepth(paused.depth()))),
            Flow::StepOut => Some(Some(Step::MaxDepth(paused.depth() - 1))),
        };
        let debugging = &mut self.host.watch.debugging;
        if let Event::Line { is_step: true, .. } = event {
            debugging.step = None;
        }
        if let Some(step) = step {
            debugging.step = step;
        }
        debugging.debugger = Some(debugger);
    }

    /// The running fiber, the one that it returns to, and so on.
    fn fiber_chain(&self) -> Vec<Id<RawFiber>> {
        // Fibers that transfer to each other can form a circle.
        const MAX: usize = 1000;
        let mut calls = self.host.waiting_fibers();
        let mut chain = Vec::new();
        let mut next = Some(self.fiber);
        while let Some(id) = next.filter(|_| chain.len() < MAX) {
            chain.push(id);
            next = self.heap.fiber(id).caller.or_else(|| calls.next());
        }
        chain
    }
}

/// Where a function is.
#[derive(Clone, Copy)]
struct Position {
    closure: Id<Closure>,
    base: u32,
    /// The instruction that is running.
    at: u32,
}

impl Position {
    /// The next instruction of the frame did not run yet, but is about to.
    fn at(frame: RawFrame) -> Self {
        Self {
            closure: frame.closure,
            base: frame.base,
            at: frame.ip,
        }
    }

    /// The function waits for a call, or failed.
    fn after(frame: RawFrame) -> Self {
        Self {
            at: frame.ip.saturating_sub(1),
            ..Self::at(frame)
        }
    }
}

/// A program that waits while a [`Debugger`] looks at it.
pub struct Paused<'a> {
    vm: &'a Vm,
    /// The function that runs.
    top: Position,
}

impl<'a> Paused<'a> {
    /// The VM, for reading its variables.
    pub fn vm(&self) -> &'a Vm {
        self.vm
    }

    /// The name of the module whose code runs.
    pub fn module(&self) -> &'a str {
        self.frame().module()
    }

    /// The 1-based line that runs.
    pub fn line(&self) -> u32 {
        self.frame().line()
    }

    /// The function that runs. After an error, it can be one of a built-in class,
    /// which [`Fiber::frames`] leaves out.
    pub fn frame(&self) -> Frame<'a> {
        Frame {
            vm: self.vm,
            position: self.top,
            stack: &self.vm.stack,
        }
    }

    /// The error, if this is about one.
    pub fn error(&self) -> Option<Value<'a>> {
        let error = self.vm.error;
        (error != Raw::NULL).then(|| Value::new(self.vm, error))
    }

    /// The running fiber, the one that waits for it, and so on.
    pub fn fibers(&self) -> impl Iterator<Item = Fiber<'a>> {
        let (vm, top) = (self.vm, self.top);
        let chain = vm.fiber_chain().into_iter().enumerate();
        chain.map(move |(index, id)| Fiber {
            vm,
            id,
            top: (index == 0).then_some(top),
        })
    }

    /// The names and values of the fields of an object, starting with the inherited
    /// ones. Other values have none. There is no name if the class was defined
    /// before a debugger was attached, and without
    /// [`Config::debug_info`](crate::Config::debug_info).
    pub fn fields(
        &self,
        object: Value<'a>,
    ) -> impl ExactSizeIterator<Item = (Option<&'a str>, Value<'a>)> {
        let vm = self.vm;
        let mut fields = Vec::new();
        if let Some(instance) = object.raw.as_object::<Instance>() {
            fields = vm.field_names(vm.heap.instance_class(instance));
            for (index, (_, value)) in fields.iter_mut().enumerate() {
                *value = Value::new(vm, vm.heap.field(instance, index as u8));
            }
        }
        fields.into_iter()
    }

    /// The name of the class of a value.
    pub fn class_name(&self, value: Value<'a>) -> String {
        let class = self.vm.class_of(value.raw);
        self.vm.text(self.vm.heap.class(class).name)
    }

    /// How many functions run, including those of built-in classes.
    fn depth(&self) -> usize {
        // There can be a million, so don't go through them. The size is exact.
        let counts = self.fibers().map(|fiber| fiber.positions().size_hint().0);
        counts.sum()
    }
}

impl Vm {
    /// The names of all fields of a class, each with null as the value.
    fn field_names(&self, class: Id<Class>) -> Vec<(Option<&str>, Value<'_>)> {
        let mut classes = Vec::new();
        let mut next = Some(class);
        while let Some(id) = next {
            let class = self.heap.class(id);
            classes.push(class);
            next = class.superclass;
        }
        let mut fields = Vec::new();
        for class in classes.into_iter().rev() {
            let names: &Option<Rc<[String]>> = &class.fields;
            let count = usize::from(class.num_fields) - fields.len();
            // There can be several classes with the same name in a module.
            let names = names.as_deref().filter(|names| names.len() == count);
            fields.extend((0..count).map(|index| {
                let name = names.map(|names| names[index].as_str());
                (name, Value::new(self, Raw::NULL))
            }));
        }
        fields
    }
}

/// A fiber that runs, or waits for the one that does.
#[derive(Clone, Copy)]
pub struct Fiber<'a> {
    vm: &'a Vm,
    id: Id<RawFiber>,
    /// Its running function, if this is the running fiber.
    top: Option<Position>,
}

impl<'a> Fiber<'a> {
    /// The functions that run or wait for others, innermost first. Those of built-in
    /// classes are left out, like in stack traces.
    pub fn frames(self) -> impl Iterator<Item = Frame<'a>> {
        let stack: &[Raw] = match self.top {
            Some(_) => &self.vm.stack,
            None => &self.vm.heap.fiber(self.id).stack,
        };
        let frames = self.positions().map(move |position| Frame {
            vm: self.vm,
            position,
            stack,
        });
        frames.filter(|frame| frame.module_name().is_some())
    }

    fn positions(self) -> impl Iterator<Item = Position> + 'a {
        let fiber = self.vm.heap.fiber(self.id);
        let (top, frames) = match (self.top, fiber.state) {
            (Some(top), _) => (Some(top), &self.vm.frames),
            (None, State::Suspended(frame) | State::Waiting(frame)) => {
                (Some(Position::after(frame)), &fiber.frames)
            }
            _ => (None, &fiber.frames),
        };
        let waiting = frames.iter().rev().map(|&frame| Position::after(frame));
        top.into_iter().chain(waiting)
    }
}

/// A call of a function.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    vm: &'a Vm,
    position: Position,
    stack: &'a [Raw],
}

impl<'a> Frame<'a> {
    fn raw_function(self) -> &'a crate::loader::Function {
        let function = self.vm.heap.closure(self.position.closure).function;
        &self.vm.functions[function.0 as usize]
    }

    fn module_name(self) -> Option<&'a str> {
        let module = self.raw_function().module;
        self.vm.program.modules[module].name.as_deref()
    }

    /// The name of the module that the function is in. Empty for built-in classes.
    pub fn module(self) -> &'a str {
        self.module_name().unwrap_or_default()
    }

    /// The 1-based line that runs.
    pub fn line(self) -> u32 {
        // `Fiber.transferError` can abort a fiber before it started.
        let at = self.position.at.max(self.raw_function().start);
        self.vm.program.lines[at as usize]
    }

    /// The function's name, as in stack traces.
    pub fn function(self) -> &'a str {
        &self.raw_function().name
    }

    /// The object that a method was called on. For other functions, what `this` is in
    /// the method around them, or the function itself.
    pub fn receiver(self) -> Value<'a> {
        let this = self.upvalues().find(|(name, _)| *name == "this");
        this.map_or_else(|| self.slot(0), |(_, value)| value)
    }

    /// The names and values of the parameters and local variables that exist at this
    /// line. If two have the same name, the first one hides the other.
    pub fn locals(self) -> impl Iterator<Item = (&'a str, Value<'a>)> {
        let function = self.raw_function();
        let at = self.position.at.saturating_sub(function.start);
        let names = function.names.iter().flat_map(|names| &names.locals);
        names
            .filter(move |local| local.scope.contains(&at))
            .map(move |local| (&*local.name, self.slot(local.slot)))
    }

    /// The names and values of the variables of outer functions that this one uses.
    /// They can include `this`.
    pub fn upvalues(self) -> impl Iterator<Item = (&'a str, Value<'a>)> {
        let vm = self.vm;
        let names = self.raw_function().names.iter();
        let names = names.flat_map(|names| &names.upvalues);
        let upvalues = &vm.heap.closure(self.position.closure).upvalues;
        names.zip(upvalues).map(move |(name, &upvalue)| {
            let raw = match *vm.heap.upvalue(upvalue) {
                Upvalue::Closed(value) => value,
                Upvalue::Open { fiber, slot } => {
                    let stack = if fiber == vm.fiber {
                        &vm.stack
                    } else {
                        &vm.heap.fiber(fiber).stack
                    };
                    stack[slot as usize]
                }
            };
            (&**name, Value::new(vm, raw))
        })
    }

    /// The names and values of the variables of the module, starting with the built-in
    /// classes.
    pub fn module_variables(self) -> impl Iterator<Item = (&'a str, Value<'a>)> {
        let program = &self.vm.program;
        let variables = program.modules[self.raw_function().module].variables();
        variables
            .map(move |(name, slot)| (name, Value::new(self.vm, program.globals[slot as usize])))
    }

    fn slot(self, slot: u32) -> Value<'a> {
        let raw = self.stack.get((self.position.base + slot) as usize);
        Value::new(self.vm, raw.copied().unwrap_or(Raw::NULL))
    }
}
