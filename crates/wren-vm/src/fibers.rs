//! Fibers, and switching between them.
//!
//! The state of the running fiber is in the VM and in the local variables of the
//! interpreter. Switching stores it in the fiber, and loads that of the other one.
//! No Rust function calls itself for that, no matter how fibers call each other.

use alloc::format;
use alloc::vec::Vec;
use core::mem::{replace, swap, take};

use crate::builtins::receiver;
use crate::heap::{Closure, Upvalue};
use crate::interpreter::Frame;
use crate::loader::WINDOW;
use crate::value::{Id, Value};
use crate::vm::{OpenUpvalues, Raised, Vm};

#[derive(Default)]
pub(crate) struct Fiber {
    pub(crate) state: State,
    pub(crate) invoked: Invoked,
    /// The fiber to continue with after this one.
    pub(crate) caller: Option<Id<Fiber>>,
    /// Why it was aborted, or `null`.
    pub(crate) error: Value,
    /// While suspended, how many slots of the stack are in use. The last one is for
    /// the value that it is resumed with.
    pub(crate) top: usize,
    /// While suspended, the slots in use, and some more.
    pub(crate) stack: Vec<Value>,
    /// The functions that wait for the one in `state`. Empty while it runs, like the
    /// open upvalues.
    pub(crate) frames: Vec<Frame>,
    pub(crate) open_upvalues: OpenUpvalues,
}

#[derive(Clone, Copy, Default)]
pub(crate) enum State {
    /// It will call this function.
    New(Id<Closure>),
    Running,
    Suspended(Frame),
    /// It called a foreign method that called Wren, and continues here afterwards.
    /// Nothing else may resume it.
    Waiting(Frame),
    /// The function returned, or the fiber was aborted.
    #[default]
    Finished,
}

/// How a fiber was started or last resumed.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Invoked {
    /// By [`Vm::interpret`].
    Root,
    /// By `try`, so the caller gets its error.
    Try,
    #[default]
    Other,
}

/// What the methods of `Fiber` do that continue with another fiber.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switch {
    Call,
    Try,
    Transfer,
    TransferError,
    Yield,
    Suspend,
}

impl Switch {
    fn verb(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Try => "try",
            Self::Transfer | Self::TransferError => "transfer to",
            Self::Yield | Self::Suspend => "return to",
        }
    }
}

/// Most fibers use few slots when they are suspended. Up to this number, those are
/// copied, so that these fibers share a stack that has room for a window.
const MAX_COPIED: usize = 64;

/// Slots are copied in blocks of this size.
const BLOCK: usize = 8;

/// Copy at least `count` slots, in whole blocks. Both must have room for those.
#[inline(always)]
fn copy_slots(from: &[Value], to: &mut [Value], count: usize) {
    if let (Some(from), Some(to), true) = (
        from.first_chunk::<BLOCK>(),
        to.first_chunk_mut::<BLOCK>(),
        count <= BLOCK,
    ) {
        *to = *from;
        return;
    }
    let count = count.next_multiple_of(BLOCK);
    let (from, to) = (&from[..count], &mut to[..count]);
    let (from, to) = (from.as_chunks::<BLOCK>().0, to.as_chunks_mut::<BLOCK>().0);
    for (from, to) in from.iter().zip(to) {
        *to = *from;
    }
}

/// Exchange the contents of vectors, unless both are empty.
#[inline(always)]
fn exchange<T>(stored: &mut Vec<T>, active: &mut Vec<T>) {
    if !(stored.is_empty() && active.is_empty()) {
        swap(stored, active);
    }
}

/// A stack or list of frames with more items than this is freed when nothing uses it.
const MAX_IDLE: usize = 1024;

/// How large a stack should be that has `len` slots, of which `used` are in use.
pub(crate) fn size_after_shrinking(len: usize, used: usize) -> usize {
    if len > MAX_IDLE && used < len / 4 {
        used + used.max(WINDOW)
    } else {
        len
    }
}

impl Fiber {
    pub(crate) fn new(function: Id<Closure>) -> Self {
        Self {
            state: State::New(function),
            ..Self::default()
        }
    }

    /// Whether another fiber can continue with this one.
    fn can_continue(&self) -> bool {
        !matches!(self.state, State::Waiting(_) | State::Finished)
    }

    pub(crate) fn is_done(&self) -> bool {
        matches!(self.state, State::Finished)
    }

    fn is_waiting(&self) -> bool {
        matches!(self.state, State::Waiting(_))
    }

    /// Split the stack into the slots in use and the others.
    pub(crate) fn split_stack(&mut self) -> (&mut [Value], &mut [Value]) {
        let top = match self.state {
            State::Suspended(_) | State::Waiting(_) => self.top,
            _ => 0,
        };
        self.stack.split_at_mut(top)
    }

    /// How large its stack should be while it is suspended.
    pub(crate) fn size_after_shrinking(&self) -> usize {
        match self.state {
            State::Suspended(_) | State::Waiting(_) => {
                size_after_shrinking(self.stack.len(), self.top)
            }
            _ => 0,
        }
    }

    /// The memory it uses besides its slot in the heap.
    pub(crate) fn extra(&self) -> usize {
        self.stack.capacity() * size_of::<Value>()
            + self.frames.capacity() * size_of::<Frame>()
            + self.open_upvalues.capacity() * size_of::<Id<Upvalue>>()
    }
}

impl Vm {
    /// Do what a method of `Fiber` does. `here` is where the running fiber will
    /// continue. `top` is the number of slots it then uses, and the last of them is
    /// for the result.
    ///
    /// Returns where to continue, which is `here` after an error, or `None` if
    /// there is no fiber to continue with.
    #[inline(never)]
    pub(crate) fn switch(
        &mut self,
        stack: &mut Vec<Value>,
        here: Frame,
        top: usize,
        action: Switch,
        [this, argument]: [Value; 2],
    ) -> Option<Frame> {
        let next = match action {
            Switch::Suspend => None,
            Switch::Yield => {
                let fiber = self.heap.fiber_mut(self.fiber);
                fiber.invoked = Invoked::Other;
                let caller = fiber.caller.take();
                if caller.is_some_and(|caller| !self.can_return_to(caller)) {
                    return Some(here);
                }
                caller
            }
            _ => {
                let fiber = receiver(this);
                let can_run = self.prepare(fiber, action);
                if action == Switch::TransferError {
                    // Even instead of the error that it can't be resumed.
                    self.error = argument;
                }
                if !can_run {
                    // Only a result if there is no error.
                    stack[top - 1] = argument;
                    return Some(here);
                }
                Some(fiber)
            }
        };
        self.suspend(stack, here, top);
        Some(self.resume(stack, next?, argument))
    }

    /// [`Vm::switch`] for where that is unlikely.
    #[cold]
    #[inline(never)]
    pub(crate) fn rarely_switch(
        &mut self,
        stack: &mut Vec<Value>,
        here: Frame,
        top: usize,
        action: Switch,
        values: [Value; 2],
    ) -> Option<Frame> {
        self.switch(stack, here, top, action, values)
    }

    /// Check that a fiber can run, and raise an error if not.
    #[inline(always)]
    fn prepare(&mut self, id: Id<Fiber>, action: Switch) -> bool {
        let is_call = matches!(action, Switch::Call | Switch::Try);
        let fiber = self.heap.fiber_mut(id);
        if fiber.error != Value::NULL {
            self.cannot(action, "an aborted");
            return false;
        }
        if is_call {
            if fiber.caller.is_some() {
                return self.raise::<()>("Fiber has already been called.").is_ok();
            }
            if fiber.invoked == Invoked::Root {
                return self.raise::<()>("Cannot call root fiber.").is_ok();
            }
            // Upstream does this even if the fiber is finished.
            fiber.caller = Some(self.fiber);
        }
        if !fiber.can_continue() {
            self.cannot_continue(action, id);
            return false;
        }
        if action == Switch::Try {
            fiber.invoked = Invoked::Try;
        }
        true
    }

    #[cold]
    #[inline(never)]
    fn cannot(&mut self, action: Switch, which: &str) {
        self.error = self.string(&format!("Cannot {} {which} fiber.", action.verb()));
    }

    #[cold]
    #[inline(never)]
    fn cannot_continue(&mut self, action: Switch, id: Id<Fiber>) {
        let fiber = self.heap.fiber_mut(id);
        if !fiber.is_waiting() {
            let which = match fiber.error {
                Value::NULL => "a finished",
                _ => "an aborted",
            };
            return self.cannot(action, which);
        }
        if matches!(action, Switch::Call | Switch::Try) {
            fiber.caller = None;
        }
        let verb = action.verb();
        self.error = self.string(&format!(
            "Cannot {verb} a fiber that waits for a foreign method."
        ));
    }

    /// The caller can have ended if fibers transferred to each other. Upstream
    /// crashes then, or continues after the error. This raises an error.
    fn can_return_to(&mut self, caller: Id<Fiber>) -> bool {
        let can = self.heap.fiber(caller).can_continue();
        if !can {
            self.cannot_continue(Switch::Yield, caller);
        }
        can
    }

    /// Store the state of the running fiber.
    #[inline(always)]
    pub(crate) fn suspend(&mut self, stack: &mut Vec<Value>, here: Frame, top: usize) {
        let fiber = self.heap.fiber_mut(self.fiber);
        fiber.state = State::Suspended(here);
        fiber.top = top;
        exchange(&mut fiber.frames, &mut self.frames);
        exchange(&mut fiber.open_upvalues, &mut self.open_upvalues);
        if top <= MAX_COPIED {
            let before = fiber.stack.capacity();
            if fiber.stack.len() < top {
                fiber.stack.resize(top.next_multiple_of(BLOCK), Value::NULL);
            }
            copy_slots(stack, &mut fiber.stack, top);
            let after = fiber.stack.capacity();
            if after != before {
                let size = size_of::<Value>();
                self.heap.resized(before * size, after * size);
            }
        } else {
            swap(&mut fiber.stack, stack);
            swap(stack, &mut self.spare_stack);
        }
    }

    /// Make room for `size` slots.
    #[cold]
    #[inline(never)]
    pub(crate) fn grow_stack(&mut self, stack: &mut Vec<Value>, size: usize) -> Result<(), Raised> {
        let capacity = size.max(stack.len() * 2);
        let result = self.heap.reserve(stack, capacity);
        if result.is_err() {
            self.heap.is_for_stack();
        } else {
            stack.resize(stack.capacity(), Value::NULL);
        }
        result
    }

    /// Make room for the stack of a fiber that is about to run. This is always little,
    /// so it can exceed the limit. Without memory for it, raises an error.
    #[cold]
    #[inline(never)]
    fn grow_new_stack(&mut self, stack: &mut Vec<Value>, size: usize) -> bool {
        let before = stack.capacity();
        if stack.try_reserve_exact(size - stack.len()).is_err() {
            self.error = self.messages.out_of_memory;
            return false;
        }
        stack.resize(size, Value::NULL);
        self.heap.resized(
            before * size_of::<Value>(),
            stack.capacity() * size_of::<Value>(),
        );
        true
    }

    /// Make room for more frames.
    #[cold]
    #[inline(never)]
    pub(crate) fn grow_frames(&mut self) -> Result<(), Raised> {
        let max = self.config.max_call_depth;
        let count = self.frames.len();
        if count >= max {
            self.error = self.messages.stack_overflow;
            return Err(Raised);
        }
        let capacity = (count * 2).max(8).min(max);
        let result = self.heap.reserve(&mut self.frames, capacity);
        if result.is_err() {
            self.heap.is_for_stack();
        }
        result
    }

    /// Load the state of a fiber that is new or suspended, after that of the last
    /// one was stored or is not needed anymore. Raises an error if there is no memory
    /// for its stack.
    #[inline(always)]
    pub(crate) fn resume(&mut self, stack: &mut Vec<Value>, id: Id<Fiber>, value: Value) -> Frame {
        self.fiber = id;
        let fiber = self.heap.fiber_mut(id);
        let (frame, top) = match replace(&mut fiber.state, State::Running) {
            State::Suspended(frame) => (frame, fiber.top),
            State::New(closure) => {
                let function = self.heap.closure(closure).function;
                let ip = self.functions[function.0 as usize].start;
                if stack.len() >= WINDOW || self.grow_new_stack(stack, WINDOW) {
                    stack[0] = closure.into();
                    // Without a parameter, nothing reads this.
                    stack[1] = value;
                }
                return Frame {
                    closure,
                    ip,
                    base: 0,
                };
            }
            State::Running | State::Waiting(_) | State::Finished => {
                unreachable!("only suspended fibers are resumed")
            }
        };
        if top > MAX_COPIED {
            swap(stack, &mut self.spare_stack);
            swap(&mut fiber.stack, stack);
        } else {
            let size = frame.base as usize + WINDOW;
            if stack.len() < size && !self.grow_new_stack(stack, size) {
                return frame;
            }
        }
        let fiber = self.heap.fiber_mut(id);
        exchange(&mut fiber.frames, &mut self.frames);
        exchange(&mut fiber.open_upvalues, &mut self.open_upvalues);
        if top <= MAX_COPIED {
            copy_slots(&fiber.stack, stack, top);
        }
        stack[top - 1] = value;
        frame
    }

    /// End the running fiber, whose function returned `value`, and return to its
    /// caller. The result is as for [`Vm::switch`].
    #[inline(never)]
    pub(crate) fn finish(
        &mut self,
        stack: &mut Vec<Value>,
        here: Frame,
        value: Value,
    ) -> Option<Frame> {
        self.end(self.fiber);
        self.free_large(stack);
        let Some(caller) = self.heap.fiber_mut(self.fiber).caller.take() else {
            self.host.result = value;
            return None;
        };
        if !self.can_return_to(caller) {
            return Some(here);
        }
        Some(self.resume(stack, caller, value))
    }

    /// Mark a fiber as finished, and free what it doesn't need anymore.
    pub(crate) fn end(&mut self, id: Id<Fiber>) {
        let fiber = self.heap.fiber_mut(id);
        fiber.state = State::Finished;
        let extra = fiber.extra();
        if extra == 0 {
            return;
        }
        let stack = take(&mut fiber.stack);
        fiber.frames = Vec::new();
        for upvalue in take(&mut fiber.open_upvalues) {
            let upvalue = self.heap.upvalue_mut(upvalue);
            if let Upvalue::Open { slot, .. } = *upvalue {
                *upvalue = Upvalue::Closed(stack[slot as usize]);
            }
        }
        self.heap.resized(extra, 0);
    }

    /// Abort the running fiber because of [`Vm::error`], and those that called it,
    /// up to one that was called with `try`. Returns where the caller of that one
    /// continues, or `None` if there is none. A foreign method that waits for this
    /// gets the error itself.
    pub(crate) fn unwind(&mut self, stack: &mut Vec<Value>) -> Option<Frame> {
        let mut id = self.fiber;
        let caller = loop {
            self.end(id);
            let fiber = self.heap.fiber_mut(id);
            fiber.error = self.error;
            if fiber.invoked == Invoked::Try {
                break fiber.caller?;
            }
            id = fiber.caller.take()?;
            if self.heap.fiber(id).is_waiting() {
                return None;
            }
        };
        if !self.heap.fiber(caller).can_continue() {
            return None;
        }
        self.leave(stack);
        self.host.trace = (Vec::new(), 0);
        let error = replace(&mut self.error, Value::NULL);
        Some(self.resume(stack, caller, error))
    }

    /// Forget what the running fiber was doing. Closures can outlive the variables
    /// they refer to.
    pub(crate) fn leave(&mut self, stack: &mut Vec<Value>) {
        self.close_upvalues(stack, 0);
        self.frames.clear();
        self.free_large(stack);
    }

    /// Free what the calls of the fiber that ended needed, if that is much. Otherwise,
    /// others use it again.
    #[inline(always)]
    fn free_large(&mut self, stack: &mut Vec<Value>) {
        if stack.len() > MAX_IDLE {
            self.heap.free(stack);
        }
        if self.frames.capacity() > MAX_IDLE {
            self.heap.free(&mut self.frames);
        }
    }

    /// A variable that is still on the stack of a fiber that doesn't run.
    #[cold]
    #[inline(never)]
    pub(crate) fn suspended_variable(&mut self, fiber: Id<Fiber>, slot: u32) -> &mut Value {
        &mut self.heap.fiber_mut(fiber).stack[slot as usize]
    }
}
