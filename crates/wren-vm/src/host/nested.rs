//! Calling Wren from Rust, also from foreign methods that Wren called.
//!
//! Each call has its own fiber. The one that called the foreign method waits, and
//! can't be resumed until the method returns.

use alloc::format;
use alloc::rc::Rc;
use core::mem::{replace, take};

use super::binding::VmCall;
use super::handle::HandleTable;
use super::output::arguments::Slots;
use super::{Args, Function, Handle, Returned, Value, VmMethodFn};
use crate::bytecode::{op, Word};
use crate::classes::arity;
use crate::error::{Error, RuntimeError};
use crate::fibers::{Fiber, Invoked, State};
use crate::heap::{Closure, Heap, Moves};
use crate::interpreter::{run, Frame};
use crate::loader::WINDOW;
use crate::value::{Id, Value as Raw};
use crate::vm::{FunctionId, Raised, Vm};

/// The most values that a call passes: the receiver and 8 arguments.
const MAX_VALUES: usize = 9;

/// What uses the VM.
#[derive(Clone, Copy)]
pub(crate) enum Control {
    /// No Wren code is running.
    Idle,
    /// The interpreter. No other code sees this, except after a panic.
    Interpreter,
    /// A foreign method that can call Wren. The running fiber continues at `here`,
    /// and uses `top` slots.
    Foreign { here: Frame, top: usize },
}

/// A call from Rust.
pub(crate) struct NestedCall {
    fiber: Id<Fiber>,
    /// The fiber that called the foreign method that makes the call.
    waiting: Option<Id<Fiber>>,
}

impl NestedCall {
    pub(crate) fn change(&mut self, moves: &Moves<'_>) {
        moves.fiber(&mut self.fiber);
        if let Some(waiting) = &mut self.waiting {
            moves.fiber(waiting);
        }
    }

    pub(crate) fn mark(&self, heap: &mut Heap) {
        heap.mark(self.fiber.into());
        if let Some(waiting) = self.waiting {
            heap.mark(waiting.into());
        }
    }
}

impl super::Host {
    /// Whether a foreign method uses the VM, or waits for a call.
    pub(crate) fn is_waiting(&self) -> bool {
        matches!(self.control, Control::Foreign { .. })
            || self.nested.iter().any(|call| call.waiting.is_some())
    }

    #[cfg(feature = "debugger")]
    /// The fibers that called the foreign methods that are running, innermost first.
    pub(crate) fn waiting_fibers(&self) -> impl Iterator<Item = Id<Fiber>> + '_ {
        self.nested.iter().rev().filter_map(|call| call.waiting)
    }
}

/// What happens to a fiber that Rust started, if it does not finish.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Suspended {
    /// Scripts can resume it later.
    Keep,
    End,
}

/// The name of a method and how many arguments it has, for [`Vm::invoke`].
#[derive(Clone)]
pub struct Method {
    /// Tells which VM it is from.
    table: Rc<HandleTable>,
    call: Call,
}

#[derive(Clone, Copy)]
struct Call {
    symbol: u16,
    arity: u8,
}

/// A [`Method`], or its signature. That is its name with a `_` for each argument,
/// such as `join(_)`, `count` or `[_]=(_)`.
pub trait Signature: signature::Resolve {}

mod signature {
    use super::{Call, Error, Vm};

    pub trait Resolve {
        #[expect(private_interfaces, reason = "only this crate can call it")]
        fn resolve(self, vm: &mut Vm) -> Result<Call, Error>;
    }
}

impl Signature for &Method {}
#[expect(private_interfaces, reason = "only this crate can call it")]
impl signature::Resolve for &Method {
    fn resolve(self, vm: &mut Vm) -> Result<Call, Error> {
        if Rc::ptr_eq(&self.table, &vm.host.handles) {
            Ok(self.call)
        } else {
            Err("The method belongs to another VM.".into())
        }
    }
}

impl Signature for &str {}
#[expect(private_interfaces, reason = "only this crate can call it")]
impl signature::Resolve for &str {
    fn resolve(self, vm: &mut Vm) -> Result<Call, Error> {
        let before = vm.symbols.size();
        let symbol = vm.symbols.try_intern(self);
        vm.heap.resized(before, vm.symbols.size());
        if vm.symbols.should_sweep() {
            vm.heap.collect_soon();
        }
        match symbol {
            Some(symbol) => Ok(Call {
                symbol,
                arity: arity(self),
            }),
            None => Err("There are too many different methods.".into()),
        }
    }
}

/// Lends the VM to a foreign method. If the method panics, the VM can't be used
/// again.
struct Lent<'a>(&'a mut Vm);

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        self.0.host.control = Control::Interpreter;
    }
}

impl Vm {
    /// Call a function.
    ///
    /// ```
    /// use wren_vm::{Config, Error, Function, Vm};
    ///
    /// let mut vm = Vm::new(Config::default());
    /// vm.interpret("main", "var area = Fn.new {|width, height| width * height }")?;
    /// let area: Function = vm.variable("main", "area")?.to()?;
    /// let size: f64 = vm.call(&area, (3, 4.5))?.to()?;
    /// assert_eq!(size, 13.5);
    /// # Ok::<(), Error>(())
    /// ```
    pub fn call<A: Args>(&mut self, function: &Function, args: A) -> Result<Value<'_>, Error> {
        self.check_usable();
        self.collect_if_needed(Raw::NULL)?;
        let receiver = function.handle().raw(self)?;
        let values = self.arguments(receiver, args)?;
        let Some(closure) = receiver.as_object::<Closure>() else {
            unreachable!("a `Function` refers to a function");
        };
        if let Err(Raised) = self.callee(receiver, A::COUNT as u8) {
            return Err(Error::Runtime(self.take_message()));
        }
        self.run_closure(closure, &values[..=A::COUNT], Suspended::End)
            .map(|raw| Value::new(self, raw))
    }

    /// Call a method.
    ///
    /// ```
    /// use wren_vm::{Config, Error, Vm};
    ///
    /// let mut vm = Vm::new(Config::default());
    /// let list = vm.create(["a", "b"])?;
    /// let text: &str = vm.invoke(&list, "join(_)", (", ",))?.to()?;
    /// assert_eq!(text, "a, b");
    /// # Ok::<(), Error>(())
    /// ```
    pub fn invoke<A: Args>(
        &mut self,
        receiver: &Handle,
        method: impl Signature,
        args: A,
    ) -> Result<Value<'_>, Error> {
        self.check_usable();
        self.collect_if_needed(Raw::NULL)?;
        let receiver = receiver.raw(self)?;
        let Call { symbol, arity } = method.resolve(self)?;
        if usize::from(arity) != A::COUNT {
            let name = self.symbols.name(symbol);
            let message = format!("{name} has {arity} parameters, not {}.", A::COUNT);
            return Err(message.into());
        }
        let values = self.arguments(receiver, args)?;
        // The code can be shared, as each call reads this instruction only once,
        // before anything else can change it.
        let start = self.functions[self.heap.closure(self.host.stub).function.0 as usize].start;
        self.program.code[start as usize] = Word::new(op::CALL, 0, arity, 0, symbol.into());
        self.run_closure(self.host.stub, &values[..=A::COUNT], Suspended::End)
            .map(|raw| Value::new(self, raw))
    }

    /// Look up a method by its signature, for calling it repeatedly. It does not
    /// have to exist yet. The VM never forgets the signature.
    pub fn method(&mut self, signature: &str) -> Result<Method, Error> {
        let call = signature::Resolve::resolve(signature, self)?;
        let before = self.symbols.size();
        self.symbols.keep(call.symbol);
        self.heap.resized(before, self.symbols.size());
        Ok(Method {
            table: self.host.handles.clone(),
            call,
        })
    }

    /// Create the function that calls the method for [`Vm::invoke`].
    pub(crate) fn add_stub(&mut self) {
        // `invoke` replaces the instruction.
        let function = self.core_function(Word::new(op::CALL, 0, 0, 0, 0), 0);
        let function = function.expect("there is no limit yet");
        self.heap.closure_mut(self.host.stub).function = function;
    }

    /// Run a function without parameters. It may suspend its fiber.
    pub(crate) fn run_function(&mut self, function: FunctionId) -> Result<(), Error> {
        let closure = self.heap.new_closure(Closure {
            function,
            ..Closure::default()
        });
        match self.run_closure(closure, &[closure.into()], Suspended::Keep) {
            Ok(_) | Err(Error::Yielded) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// The receiver and the arguments, followed by nulls.
    fn arguments(&mut self, receiver: Raw, args: impl Args) -> Result<[Raw; MAX_VALUES], Error> {
        let mut values = [Raw::NULL; MAX_VALUES];
        values[0] = receiver;
        args.store(self, Slots(&mut values[1..]))?;
        Ok(values)
    }

    /// Panics if there was a panic while Wren code was running. What the
    /// interpreter knew at that time is lost.
    pub(crate) fn check_usable(&self) {
        assert!(
            !matches!(self.host.control, Control::Interpreter),
            "a VM can't be used again after a panic in it"
        );
    }

    /// The function that runs, and where its slots start, if a foreign method uses
    /// the VM.
    pub(crate) fn running(&self) -> Option<(Id<Closure>, u32)> {
        match self.host.control {
            Control::Foreign { here, .. } => Some((here.closure, here.base)),
            _ => None,
        }
    }

    /// Run a closure in a new fiber. `values` are what its first slots contain.
    fn run_closure(
        &mut self,
        closure: Id<Closure>,
        values: &[Raw],
        suspended: Suspended,
    ) -> Result<Raw, Error> {
        self.check_usable();
        let mut waiting = None;
        if let Control::Foreign { here, top } = self.host.control {
            if self.host.nested.len() > self.config.max_nested_calls {
                return Err(Error::Runtime(RuntimeError {
                    message: "Stack overflow.".into(),
                    ..RuntimeError::default()
                }));
            }
            self.wait(here, top);
            waiting = Some(self.fiber);
        }
        let control = replace(&mut self.host.control, Control::Interpreter);
        let fiber = self.heap.new_fiber(Fiber {
            invoked: Invoked::Root,
            ..Fiber::new(closure)
        });
        self.host.nested.push(NestedCall { fiber, waiting });
        let start = self.resume_from_rust(fiber, Raw::NULL);
        // Without memory for the stack, there is an error.
        if let Some(slots) = self.stack.get_mut(..values.len()) {
            slots.copy_from_slice(values);
        }

        #[cfg(test)]
        let is_active = self.heap.stress.stop();
        let ended = run(self, start);
        #[cfg(test)]
        self.heap.stress.restore(is_active);
        // It can have another place now.
        let fiber = self.host.nested.last().map_or(fiber, |call| call.fiber);
        let result = replace(&mut self.host.result, Raw::NULL);
        let result = match ended {
            Err(Raised) => Err(Error::Runtime(self.take_error())),
            // Another fiber may have ended instead.
            Ok(()) if self.fiber == fiber && self.heap.fiber(fiber).is_done() => Ok(result),
            Ok(()) => Err(Error::Yielded),
        };
        if suspended == Suspended::End && !self.heap.fiber(fiber).is_done() {
            self.end(fiber);
        }
        self.host.nested.pop();
        if let Some(waiting) = waiting {
            // It stored the argument that is in the slot for a result.
            let fiber = self.heap.fiber(waiting);
            self.resume_from_rust(waiting, fiber.stack[fiber.top - 1]);
        }
        self.host.control = control;
        result
    }

    /// Suspend the running fiber until the foreign method that it called returns.
    fn wait(&mut self, here: Frame, top: usize) {
        let mut stack = take(&mut self.stack);
        self.suspend(&mut stack, here, top);
        self.stack = stack;
        self.heap.fiber_mut(self.fiber).state = State::Waiting(here);
    }

    #[inline(never)]
    fn resume_from_rust(&mut self, fiber: Id<Fiber>, value: Raw) -> Frame {
        let state = &mut self.heap.fiber_mut(fiber).state;
        let mut stack = take(&mut self.stack);
        if let State::Waiting(frame) = *state {
            *state = State::Suspended(frame);
            // The foreign method needs its stack, so this can't fail with an error.
            let size = frame.base as usize + WINDOW;
            let before = stack.capacity() * size_of::<Raw>();
            stack.reserve(size.saturating_sub(stack.len()));
            let after = stack.capacity() * size_of::<Raw>();
            self.heap.resized(before, after);
        }
        let frame = self.resume(&mut stack, fiber, value);
        self.stack = stack;
        frame
    }

    /// See [`Vm::call_foreign_body`].
    pub(crate) fn call_foreign_with_vm(
        &mut self,
        method: VmMethodFn,
        closure: Id<Closure>,
        base: u32,
        args: u8,
    ) -> Result<Raw, Raised> {
        // The function is running again before anything needs the instruction.
        let here = Frame {
            closure,
            ip: 0,
            base,
        };
        // The method can put another VM in the place of this one.
        let handles = self.host.handles.clone();
        let (first, count) = (base as usize, usize::from(args) + 1);
        let top = first + count;
        self.host.control = Control::Foreign { here, top };
        let lent = Lent(self);
        let result = method(VmCall::new(lent.0, first, count)).map(Returned::value);
        assert!(
            Rc::ptr_eq(&handles, &lent.0.host.handles),
            "a foreign method swapped the VM that called it with another one"
        );
        lent.0.check_usable();
        drop(lent);
        result.map_err(|error| self.raise_error(error))
    }

    /// Raise the error of a foreign method.
    #[cold]
    #[inline(never)]
    pub(crate) fn raise_error(&mut self, error: Error) -> Raised {
        let message = match error {
            Error::Runtime(RuntimeError {
                message,
                trace,
                omitted,
            }) => {
                self.host.trace = (trace, omitted);
                message
            }
            Error::Foreign(message) => message,
            Error::Compile(_) | Error::Yielded => format!("{error}"),
        };
        self.error = self.string(&message);
        Raised
    }

    /// The error of a primitive that Rust called.
    #[cold]
    pub(crate) fn take_message(&mut self) -> RuntimeError {
        let message = self.error_text();
        self.error = Raw::NULL;
        RuntimeError {
            message,
            ..RuntimeError::default()
        }
    }
}
