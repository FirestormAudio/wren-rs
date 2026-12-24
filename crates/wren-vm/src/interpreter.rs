//! Runs the instructions.

use core::hint::black_box;
use core::mem::take;

use crate::builtins::map;
use crate::bytecode::{op, Word, NO_CONSTANT};
use crate::error::{Error, RuntimeError, TRACE_END};
use crate::heap::{Class, Closure, Instance, List, Map, Method, Range, Upvalue};
use crate::host::Call;
use crate::loader::{LoadError, WINDOW};
use crate::symbols::operator;
use crate::value::{Id, Kind, Value};
use crate::vm::{Config, FunctionId, Raised, Vm};
use crate::watch;

/// A function that is waiting for the one it called.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub(crate) closure: Id<Closure>,
    /// The next instruction.
    pub(crate) ip: u32,
    /// Where its stack slots start.
    pub(crate) base: u32,
}

/// The stack slots that instructions of the current function can address. With
/// this size, any operand of 8 bits is a valid index.
type Window = [Value; WINDOW];

#[inline(always)]
fn window(stack: &mut [Value], base: u32) -> &mut Window {
    let base = base as usize;
    let slots = stack.get_mut(base..base + WINDOW);
    let window = slots.and_then(|slots| slots.try_into().ok());
    window.expect("every call makes room for a window")
}

impl Vm {
    /// Create a VM.
    pub fn new(config: Config) -> Self {
        Self::with_core(config)
    }

    /// Compile and run source code in a module, which is created if it does not
    /// exist yet.
    ///
    /// This also ends successfully if the script suspends its last fiber. A later
    /// script can resume it.
    pub fn interpret(&mut self, module: &str, source: &str) -> Result<(), Error> {
        self.check_usable();
        self.make_room_for(source, self.running())
            .map_err(|Raised| Error::Runtime(self.take_message()))?;
        let module = self.module(Some(module));
        // This code is not part of the VM, even if the module is.
        self.program.modules[module].find_foreign = None;
        let function = self.load(module, source, false);
        let function = function.map_err(|error| match error {
            LoadError::Compile(error) => Error::Compile(error),
            LoadError::OutOfMemory => {
                self.error = self.messages.out_of_memory;
                Error::Runtime(self.take_message())
            }
        })?;
        self.run_function(function)
    }

    /// Collect garbage if there is too much. An error if that does not help. Only what
    /// scripts and handles refer to stays, and `kept`.
    #[inline]
    pub(crate) fn collect_if_needed(&mut self, kept: Value) -> Result<(), Error> {
        if !self.heap.should_collect() {
            return Ok(());
        }
        self.host.kept = kept;
        let result = self.collect_garbage(self.running(), false);
        self.host.kept = Value::NULL;
        result.map_err(|Raised| Error::Runtime(self.take_message()))
    }

    /// Collect garbage before Rust code loads source code, if there is too much.
    /// `running` is as for [`Self::collect_garbage`].
    pub(crate) fn make_room_for(
        &mut self,
        source: &str,
        running: Option<(Id<Closure>, u32)>,
    ) -> Result<(), Raised> {
        let is_ready = !self.heap.should_collect() || self.collect_garbage(running, false).is_ok();
        if is_ready && self.check_source(source, 0).is_ok() {
            return Ok(());
        }
        let _ = self.collect_garbage(running, true);
        loop {
            self.error = Value::NULL;
            self.heap.take_shortage();
            if !self.heap.is_too_large() && self.check_source(source, 0).is_ok() {
                return Ok(());
            }
            if !self.compact(None) {
                self.heap.take_shortage();
                self.error = self.messages.out_of_memory;
                return Err(Raised);
            }
        }
    }

    /// The error that stopped the interpreter. Leaves the VM ready to run again.
    pub(crate) fn take_error(&mut self) -> RuntimeError {
        // First those that led to the error in a call that a foreign method made.
        let (mut trace, mut omitted) = take(&mut self.host.trace);
        let (calls, others) = self.stack_trace();
        trace.extend(calls);
        omitted += others;
        if trace.len() > 2 * TRACE_END {
            let middle = TRACE_END..trace.len() - TRACE_END;
            omitted += middle.len();
            trace.drain(middle);
        }
        let error = RuntimeError {
            message: self.error_text(),
            trace,
            omitted,
        };
        let mut stack = take(&mut self.stack);
        self.leave(&mut stack);
        self.stack = stack;
        self.error = Value::NULL;
        self.failed = None;
        error
    }

    #[inline(always)]
    fn find_method(&self, class: Id<Class>, symbol: u16) -> Method {
        let methods = &self.heap.class(class).methods;
        methods
            .get(usize::from(symbol))
            .copied()
            .unwrap_or_default()
    }

    /// Call a foreign method that can't call Wren, or raise an error if there is no
    /// method for `symbol`. The receiver and the arguments start at the stack slot
    /// `first`, which gets the result. Returns `here`, where the caller continues.
    ///
    /// The interpreter is slower if it does more of this itself.
    #[cold]
    #[inline(never)]
    fn call_foreign(
        &mut self,
        stack: &mut [Value],
        here: Frame,
        method: Method,
        symbol: u16,
        first: u32,
        args: u8,
    ) -> Frame {
        let first = first as usize;
        let values = &stack[first..=first + usize::from(args)];
        if let Method::Foreign(method) = method {
            match method(Call::new(self, values)) {
                Ok(result) => stack[first] = result.value(),
                Err(error) => {
                    let _ = self.raise_error(error);
                }
            }
        } else {
            self.method_not_found(self.class_of(values[0]), symbol);
        }
        // Copying it as a whole is slow, as the caller just wrote each field.
        Frame {
            ip: black_box(here.ip),
            ..here
        }
    }

    #[cold]
    #[inline(never)]
    fn method_not_found(&mut self, class: Id<Class>, symbol: u16) {
        let class = self.heap.class(class).name;
        let class = self.bytes(class).unwrap_or_default();
        let method = self.symbols.name(symbol).as_bytes();
        let message = [class, b" does not implement '", method, b"'."].concat();
        self.error = self.heap.string(&message);
    }

    /// `==`, or the opposite of `!=`, which `symbol` is. Except if both are numbers,
    /// or the class of `a` has its own method.
    #[inline(always)]
    fn equal(&self, symbol: u16, a: Value, b: Value) -> Option<bool> {
        if matches!(a.kind(), Some(Kind::Instance | Kind::Class | Kind::Foreign)) {
            // The only primitive that these can have is that of `Object`.
            let Method::Primitive(_) = self.find_method(self.class_of(a), symbol) else {
                return None;
            };
        }
        Some(self.same(a, b))
    }

    /// Returns `None` after raising an error, if it is not an instance.
    #[inline(always)]
    fn get_field(&mut self, instance: Value, field: u8) -> Option<Value> {
        let Some(instance) = instance.as_object::<Instance>() else {
            return self.not_an_instance();
        };
        Some(self.heap.field(instance, field))
    }

    /// Returns `None` after raising an error, if it is not an instance.
    #[inline(always)]
    fn set_field(&mut self, instance: Value, field: u8, value: Value) -> Option<()> {
        let Some(instance) = instance.as_object::<Instance>() else {
            return self.not_an_instance();
        };
        self.heap.set_field(instance, field, value);
        Some(())
    }

    #[cold]
    #[inline(never)]
    fn not_an_instance<T>(&mut self) -> Option<T> {
        self.raise("Only instances have fields.").ok()
    }

    /// `iterate` for ranges and lists, except if it raises an error.
    #[inline(always)]
    fn iterate(&self, sequence: Value, iterator: Value) -> Option<Value> {
        if let Some(range) = sequence.as_object::<Range>() {
            let range = self.heap.range(range);
            let (from, to) = (range.from, range.to);
            if from == to && !range.inclusive {
                return Some(Value::FALSE);
            }
            let Some(last) = iterator.as_number() else {
                return (iterator == Value::NULL).then(|| Value::number(from));
            };
            let (next, is_past) = if from < to {
                (last + 1.0, last + 1.0 > to)
            } else {
                (last - 1.0, last - 1.0 < to)
            };
            if is_past || next == to && !range.inclusive {
                return Some(Value::FALSE);
            }
            Some(Value::number(next))
        } else {
            let count = self.heap.list(sequence.as_object::<List>()?).items.len();
            let next = if iterator == Value::NULL {
                0
            } else {
                iterator.as_index()?.checked_add(1)?
            };
            Some(if next < count {
                Value::number(next as f64)
            } else {
                Value::FALSE
            })
        }
    }

    /// `iteratorValue` for ranges and lists, except if it raises an error.
    #[inline(always)]
    fn iterator_value(&self, sequence: Value, iterator: Value) -> Option<Value> {
        if sequence.as_object::<Range>().is_some() {
            return Some(iterator);
        }
        self.element(sequence, iterator)
    }

    /// The element of a list, if both are what they should be.
    #[inline(always)]
    fn element(&self, list: Value, index: Value) -> Option<Value> {
        let items = &self.heap.list(list.as_object::<List>()?).items;
        items.get(index.as_index()?).copied()
    }

    #[inline(always)]
    fn set_element(&mut self, list: Value, index: Value, value: Value) -> Option<()> {
        let items = &mut self.heap.list_mut(list.as_object::<List>()?).items;
        *items.get_mut(index.as_index()?)? = value;
        Some(())
    }
}

/// The right operand of an operator.
trait Operand {
    fn number(self) -> Option<f64>;
    fn value(self) -> Value;
}

impl Operand for Value {
    #[inline(always)]
    fn number(self) -> Option<f64> {
        self.as_number()
    }

    #[inline(always)]
    fn value(self) -> Value {
        self
    }
}

impl Operand for f64 {
    #[inline(always)]
    fn number(self) -> Option<f64> {
        Some(self)
    }

    #[inline(always)]
    fn value(self) -> Value {
        Value::number(self)
    }
}

/// `a % b` if that is easy to calculate.
#[inline(always)]
fn remainder(a: Value, b: Value) -> Option<Value> {
    let (a, b) = (a.as_index()?, b.as_index()?);
    // The result has the sign of `a`, which could be `-0`.
    (a != 0 && b != 0).then(|| Value::number((a % b) as f64))
}

/// Run the code from `next` on, until no fiber is left to run. If there is an error
/// that no fiber catches, [`Vm::frames`] are left as they were at that time.
pub(crate) fn run(vm: &mut Vm, mut next: Frame) -> Result<(), Raised> {
    if vm.error == Value::NULL && vm.spend_call().is_err() {
        vm.failed = Some(next);
    }
    loop {
        // There already is an error if there was no memory for the stack.
        if vm.error == Value::NULL {
            #[cfg(test)]
            vm.heap.stress.start();
            let ended = watch::execute(vm, next);
            #[cfg(test)]
            vm.heap.stress.stop();
            let Err(failed) = ended else {
                return Ok(());
            };
            match vm.make_room(failed) {
                Ok(again) => {
                    vm.repeat();
                    next = again;
                    continue;
                }
                Err(failed) => vm.failed = Some(failed),
            }
        }
        vm.debug_error();
        let mut stack = take(&mut vm.stack);
        let caller = vm.unwind(&mut stack);
        vm.stack = stack;
        next = caller.ok_or(Raised)?;
        vm.failed = None;
    }
}

/// The constant that an instruction refers to. The interpreter is faster if it only
/// has one copy of this, for the most frequent instruction.
#[cold]
#[inline(never)]
fn constant(code: &[Word], word: Word, ip: usize) -> Value {
    Value::from_bits(code[word.target(ip)].0)
}

/// Run the code from `start` on, until a fiber fails or none is left to run. Returns
/// which function failed, and the instruction after the one that did.
///
/// There is a second instance of this for the budget and the debugger, which is
/// slower. It is the one that is `WATCHED`. See [`watch`].
#[inline(never)]
pub(crate) fn execute<const WATCHED: bool>(vm: &mut Vm, start: Frame) -> Result<(), Frame> {
    // Being local variables lets the compiler keep them in registers.
    let mut code = take(&mut vm.program.code);
    let mut stack = take(&mut vm.stack);
    let mut closure = start.closure;
    let mut ip = start.ip as usize;
    let mut base = start.base;
    let mut frame = window(&mut stack, base);
    // The line that the debugger knows about.
    let mut line = 0;
    if WATCHED {
        line = vm.line_before(closure, ip);
    }

    let result = 'run: loop {
        macro_rules! here {
            () => {
                Frame {
                    closure,
                    ip: ip as u32,
                    base,
                }
            };
        }
        /// Stop because of an error, see [`Raised`].
        macro_rules! fail {
            () => {
                break 'run Err(Raised)
            };
        }
        macro_rules! raise {
            ($message:expr) => {{
                let _ = vm.raise::<()>($message);
                fail!()
            }};
        }
        /// Continue in another fiber, or in the same one if it failed.
        macro_rules! switch {
            ($next:expr) => {{
                let Some(next) = $next else {
                    break 'run Ok(());
                };
                closure = next.closure;
                ip = next.ip as usize;
                base = next.base;
                if WATCHED {
                    line = vm.line_before(closure, ip);
                }
                if vm.error != Value::NULL {
                    fail!();
                }
                frame = window(&mut stack, base);
                continue 'run;
            }};
        }
        /// Do something that needs the whole VM, and return the result unless it is an
        /// error. Then `frame` has to be set again.
        macro_rules! outside {
            ($action:expr) => {{
                vm.program.code = code;
                vm.stack = stack;
                let result = $action;
                code = take(&mut vm.program.code);
                stack = take(&mut vm.stack);
                let Ok(value) = result else { fail!() };
                value
            }};
        }
        macro_rules! collect {
            () => {
                outside!(vm.collect_garbage(Some((closure, base)), false))
            };
        }
        /// Count a call or a loop iteration.
        macro_rules! count {
            () => {
                // The other instance is slower if it only has unreachable code for this.
                #[cfg(feature = "budget")]
                if WATCHED && vm.spend_call().is_err() {
                    fail!();
                }
            };
        }

        let word: Word = code[ip];
        if WATCHED && vm.is_new_line(word, ip) && vm.program.lines[ip] != line {
            let before = line;
            line = vm.program.lines[ip];
            outside!(vm.debug_line(here!(), before));
            frame = window(&mut stack, base);
        }
        ip += 1;
        let (a, b, c) = (
            usize::from(word.a()),
            usize::from(word.b()),
            usize::from(word.c()),
        );

        /// Call the method of an operator, after its fast path didn't apply.
        macro_rules! operator {
            ($name:literal, $receiver:expr, $($argument:expr),*) => {{
                let values = [$receiver, $($argument),*];
                let mut slot = word.a();
                for value in values {
                    frame[usize::from(slot)] = value;
                    slot = slot.wrapping_add(1);
                }
                (word.a(), values.len() as u8 - 1, const { operator($name) })
            }};
        }
        macro_rules! arithmetic {
            ($name:literal, $calculate:expr, $right:expr, $result:expr) => {{
                let (left, right) = (frame[b], $right);
                if let (Some(left), Some(right)) = (left.as_number(), right.number()) {
                    let result: u8 = $result;
                    frame[usize::from(result)] = Value::number($calculate(left, right));
                    // Skip the move for the other case.
                    ip += usize::from(result != word.a());
                    continue 'run;
                }
                operator!($name, left, right.value())
            }};
        }
        macro_rules! compare {
            ($name:literal, $compare:expr, $right:expr, $then:ident) => {{
                let (left, right) = (frame[b], $right);
                if let (Some(left), Some(right)) = (left.as_number(), right.number()) {
                    $then!($compare(&left, &right));
                }
                operator!($name, left, right.value())
            }};
        }
        macro_rules! equal {
            ($name:literal, $expected:literal, $right:expr, $then:ident) => {{
                let (left, right) = (frame[b], $right);
                if let (Some(left), Some(right)) = (left.as_number(), right.number()) {
                    $then!((left == right) == $expected);
                }
                if let Some(equal) = vm.equal(const { operator($name) }, left, right.value()) {
                    $then!(equal == $expected);
                }
                operator!($name, left, right.value())
            }};
        }
        // What to do with the result of a comparison.
        macro_rules! set {
            ($condition:expr) => {{
                frame[a] = Value::bool($condition);
                continue 'run;
            }};
        }
        macro_rules! jump {
            ($condition:expr) => {{
                let is_true = $condition;
                let jump = code[ip];
                ip += 1;
                if !is_true {
                    ip = jump.target(ip);
                }
                continue 'run;
            }};
        }

        // The closure to call, where its code starts, and the slot of its receiver.
        let (callee, start, callee_base) = 'enter: {
            let (at, args, symbol, method) = 'method: {
                let (at, args, symbol) = match word.op() {
                    op::MOVE => {
                        frame[a] = frame[b];
                        continue 'run;
                    }
                    op::CONSTANT => {
                        frame[a] = Value::from_bits(code[word.target(ip)].0);
                        continue 'run;
                    }
                    op::GLOBAL => {
                        frame[a] = vm.program.globals[word.d() as usize];
                        continue 'run;
                    }
                    op::SET_GLOBAL => {
                        vm.program.globals[word.d() as usize] = frame[a];
                        continue 'run;
                    }
                    op::UPVALUE => {
                        let upvalue = vm.heap.closure(closure).upvalues[b];
                        let value = match *vm.heap.upvalue(upvalue) {
                            Upvalue::Closed(value) => value,
                            Upvalue::Open { fiber, slot } if fiber != vm.fiber => {
                                *vm.suspended_variable(fiber, slot)
                            }
                            Upvalue::Open { slot, .. } => {
                                let value = stack[slot as usize];
                                frame = window(&mut stack, base);
                                value
                            }
                        };
                        frame[a] = value;
                        continue 'run;
                    }
                    op::SET_UPVALUE => {
                        let value = frame[a];
                        let upvalue = vm.heap.closure(closure).upvalues[b];
                        match *vm.heap.upvalue(upvalue) {
                            Upvalue::Closed(_) => {
                                *vm.heap.upvalue_mut(upvalue) = Upvalue::Closed(value);
                            }
                            Upvalue::Open { fiber, slot } if fiber != vm.fiber => {
                                *vm.suspended_variable(fiber, slot) = value;
                            }
                            Upvalue::Open { slot, .. } => {
                                stack[slot as usize] = value;
                                frame = window(&mut stack, base);
                            }
                        }
                        continue 'run;
                    }
                    op::FIELD => {
                        let Some(value) = vm.get_field(frame[b], word.c()) else {
                            fail!();
                        };
                        frame[a] = value;
                        continue 'run;
                    }
                    op::SET_FIELD => {
                        if vm.set_field(frame[a], word.c(), frame[b]).is_none() {
                            fail!();
                        }
                        continue 'run;
                    }
                    op::LOAD_FAR => {
                        let value = stack[(base + word.d()) as usize];
                        frame = window(&mut stack, base);
                        frame[a] = value;
                        continue 'run;
                    }
                    op::STORE_FAR => {
                        let value = frame[a];
                        stack[(base + word.d()) as usize] = value;
                        frame = window(&mut stack, base);
                        continue 'run;
                    }
                    op::RESERVE => {
                        // Calls check that there is room for a window after their
                        // receiver, but not the instructions above.
                        let size = (base + word.d()) as usize + WINDOW;
                        if stack.len() < size && vm.grow_stack(&mut stack, size).is_err() {
                            fail!();
                        }
                        frame = window(&mut stack, base);
                        continue 'run;
                    }

                    op::JUMP => {
                        ip = word.target(ip);
                        continue 'run;
                    }
                    op::LOOP => {
                        count!();
                        if WATCHED {
                            // The next iteration is news, even if it is in the same line.
                            line = 0;
                        }
                        if vm.heap.should_collect() {
                            collect!();
                            frame = window(&mut stack, base);
                        }
                        ip = word.target(ip);
                        continue 'run;
                    }
                    op::JUMP_IF_FALSE => {
                        if frame[a].is_falsy() {
                            ip = word.target(ip);
                        }
                        continue 'run;
                    }
                    op::JUMP_IF_TRUE => {
                        if !frame[a].is_falsy() {
                            ip = word.target(ip);
                        }
                        continue 'run;
                    }

                    op::ADD => arithmetic!("+(_)", |a, b| a + b, frame[c], word.d() as u8),
                    op::SUBTRACT => arithmetic!("-(_)", |a, b| a - b, frame[c], word.d() as u8),
                    op::MULTIPLY => arithmetic!("*(_)", |a, b| a * b, frame[c], word.d() as u8),
                    op::DIVIDE => arithmetic!("/(_)", |a, b| a / b, frame[c], word.d() as u8),
                    op::ADD_NUMBER => {
                        arithmetic!("+(_)", |a, b| a + b, word.number(), word.c())
                    }
                    op::SUBTRACT_NUMBER => {
                        arithmetic!("-(_)", |a, b| a - b, word.number(), word.c())
                    }
                    op::MULTIPLY_NUMBER => {
                        arithmetic!("*(_)", |a, b| a * b, word.number(), word.c())
                    }
                    op::DIVIDE_NUMBER => {
                        arithmetic!("/(_)", |a, b| a / b, word.number(), word.c())
                    }
                    op::REMAINDER => {
                        if let Some(result) = remainder(frame[b], frame[c]) {
                            frame[a] = result;
                            continue 'run;
                        }
                        operator!("%(_)", frame[b], frame[c])
                    }
                    op::LESS => compare!("<(_)", f64::lt, frame[c], set),
                    op::GREATER => compare!(">(_)", f64::gt, frame[c], set),
                    op::LESS_EQUAL => compare!("<=(_)", f64::le, frame[c], set),
                    op::GREATER_EQUAL => compare!(">=(_)", f64::ge, frame[c], set),
                    op::EQUAL => equal!("==(_)", true, frame[c], set),
                    op::NOT_EQUAL => equal!("!=(_)", false, frame[c], set),
                    op::LESS_NUMBER => compare!("<(_)", f64::lt, word.number(), set),
                    op::GREATER_NUMBER => compare!(">(_)", f64::gt, word.number(), set),
                    op::LESS_EQUAL_NUMBER => compare!("<=(_)", f64::le, word.number(), set),
                    op::GREATER_EQUAL_NUMBER => compare!(">=(_)", f64::ge, word.number(), set),
                    op::EQUAL_NUMBER => equal!("==(_)", true, word.number(), set),
                    op::NOT_EQUAL_NUMBER => equal!("!=(_)", false, word.number(), set),
                    op::JUMP_LESS => compare!("<(_)", f64::lt, frame[c], jump),
                    op::JUMP_GREATER => compare!(">(_)", f64::gt, frame[c], jump),
                    op::JUMP_LESS_EQUAL => compare!("<=(_)", f64::le, frame[c], jump),
                    op::JUMP_GREATER_EQUAL => compare!(">=(_)", f64::ge, frame[c], jump),
                    op::JUMP_EQUAL => equal!("==(_)", true, frame[c], jump),
                    op::JUMP_NOT_EQUAL => equal!("!=(_)", false, frame[c], jump),
                    op::JUMP_LESS_NUMBER => compare!("<(_)", f64::lt, word.number(), jump),
                    op::JUMP_GREATER_NUMBER => compare!(">(_)", f64::gt, word.number(), jump),
                    op::JUMP_LESS_EQUAL_NUMBER => {
                        compare!("<=(_)", f64::le, word.number(), jump)
                    }
                    op::JUMP_GREATER_EQUAL_NUMBER => {
                        compare!(">=(_)", f64::ge, word.number(), jump)
                    }
                    op::JUMP_EQUAL_NUMBER => equal!("==(_)", true, word.number(), jump),
                    op::JUMP_NOT_EQUAL_NUMBER => equal!("!=(_)", false, word.number(), jump),
                    op::NOT => {
                        let value = frame[b];
                        if value == Value::TRUE || value.is_falsy() {
                            set!(value.is_falsy());
                        }
                        operator!("!", value,)
                    }
                    op::NEGATE => {
                        let value = frame[b];
                        if let Some(number) = value.as_number() {
                            frame[a] = Value::number(-number);
                            continue 'run;
                        }
                        operator!("-", value,)
                    }
                    op::SUBSCRIPT => {
                        if let Some(value) = vm.element(frame[b], frame[c]) {
                            frame[a] = value;
                            continue 'run;
                        }
                        if let Some(map) = frame[b].as_object::<Map>() {
                            let Ok(value) = map::get(vm, map, frame[c]) else {
                                fail!();
                            };
                            frame[a] = value;
                            continue 'run;
                        }
                        operator!("[_]", frame[b], frame[c])
                    }
                    op::SET_SUBSCRIPT => {
                        let value = frame[usize::from(word.d() as u8)];
                        if vm.set_element(frame[b], frame[c], value).is_some() {
                            frame[a] = value;
                            continue 'run;
                        }
                        if let Some(map) = frame[b].as_object::<Map>() {
                            if map::insert(vm, map, frame[c], value).is_err() {
                                fail!();
                            }
                            frame[a] = value;
                            continue 'run;
                        }
                        operator!("[_]=(_)", frame[b], frame[c], value)
                    }
                    op::ITERATE => {
                        match vm.iterate(frame[b], frame[c]) {
                            Some(Value::FALSE) => {
                                frame[a] = Value::FALSE;
                                continue 'run;
                            }
                            Some(next) => {
                                frame[c] = next;
                                ip += 2;
                                continue 'run;
                            }
                            None => {}
                        }
                        operator!("iterate(_)", frame[b], frame[c])
                    }
                    op::ITERATOR_VALUE => {
                        if let Some(value) = vm.iterator_value(frame[b], frame[c]) {
                            frame[a] = value;
                            continue 'run;
                        }
                        operator!("iteratorValue(_)", frame[b], frame[c])
                    }

                    op::CALL => (word.a(), word.b(), word.d() as u16),
                    op::SUPER => {
                        let next = code[ip];
                        ip += 1;
                        let superclass = constant(&code, next, ip);
                        let symbol = word.d() as u16;
                        let Some(superclass) = superclass.as_object::<Class>() else {
                            unreachable!("methods are bound before they are called");
                        };
                        let method = vm.find_method(superclass, symbol);
                        if let Method::None = method {
                            vm.method_not_found(superclass, symbol);
                            fail!();
                        }
                        break 'method (word.a(), word.b(), symbol, method);
                    }
                    op::CALL_FAR => {
                        let next = code[ip];
                        ip += 1;
                        let position = base + word.d();
                        let at = position as usize;
                        let mut values = [Value::NULL; 3];
                        let count = values.len().min(b + 1);
                        values[..count].copy_from_slice(&stack[at..at + count]);
                        let superclass = match next.d() {
                            NO_CONSTANT => None,
                            _ => constant(&code, next, ip).as_object(),
                        };
                        let class = superclass.unwrap_or_else(|| vm.class_of(values[0]));
                        let symbol = u16::from_le_bytes([next.b(), next.c()]);
                        let method = vm.find_method(class, symbol);
                        match method {
                            Method::Primitive(method) => {
                                let budget = if WATCHED {
                                    vm.budget_before_work()
                                } else {
                                    None
                                };
                                let Ok(result) = method(vm, values[0], values[1], values[2]) else {
                                    if WATCHED {
                                        vm.undo_work(budget);
                                    }
                                    fail!();
                                };
                                stack[at] = result;
                                frame = window(&mut stack, base);
                                continue 'run;
                            }
                            Method::Block(closure, start) => {
                                break 'enter (closure, start, position);
                            }
                            Method::CallFn => {
                                let Ok((closure, start)) = vm.callee(values[0], word.b()) else {
                                    fail!();
                                };
                                break 'enter (closure, start, position);
                            }
                            Method::Switch(action) => {
                                count!();
                                if vm.heap.should_collect() {
                                    collect!();
                                }
                                let values = [values[0], values[1]];
                                switch!(vm.rarely_switch(
                                    &mut stack,
                                    here!(),
                                    at + 1,
                                    action,
                                    values
                                ));
                            }
                            Method::GetField(field) => {
                                let Some(result) = vm.get_field(values[0], field) else {
                                    fail!();
                                };
                                stack[at] = result;
                                frame = window(&mut stack, base);
                                continue 'run;
                            }
                            Method::SetField(field) => {
                                if vm.set_field(values[0], field, values[1]).is_none() {
                                    fail!();
                                }
                                stack[at] = values[1];
                                frame = window(&mut stack, base);
                                continue 'run;
                            }
                            Method::Foreign(_) => {
                                count!();
                                let next = vm.call_foreign(
                                    &mut stack,
                                    here!(),
                                    method,
                                    symbol,
                                    position,
                                    word.b(),
                                );
                                switch!(Some(next));
                            }
                            Method::None => {
                                vm.method_not_found(class, symbol);
                                fail!();
                            }
                        }
                    }
                    op::RETURN => {
                        let value = frame[a];
                        if !vm.open_upvalues.is_empty() {
                            vm.close_upvalues(&stack, base);
                            frame = window(&mut stack, base);
                        }
                        let Some(caller) = vm.frames.pop() else {
                            switch!(vm.finish(&mut stack, here!(), value));
                        };
                        frame[0] = value;
                        closure = caller.closure;
                        ip = caller.ip as usize;
                        base = caller.base;
                        if WATCHED {
                            line = vm.line_before(closure, ip);
                        }
                        frame = window(&mut stack, base);
                        continue 'run;
                    }

                    op::CLOSURE | op::METHOD_CLOSURE => {
                        let function = FunctionId(word.d());
                        let Ok(new) = vm.new_closure(function, closure, base) else {
                            fail!();
                        };
                        frame[a] = new.into();
                        continue 'run;
                    }
                    op::CLOSE_UPVALUES => {
                        vm.close_upvalues(&stack, base + word.d());
                        frame = window(&mut stack, base);
                        continue 'run;
                    }
                    op::CONSTRUCT => {
                        let Some(class) = frame[0].as_object::<Class>() else {
                            raise!("Only classes can be constructed.");
                        };
                        let num_fields = vm.heap.class(class).num_fields;
                        let Ok(instance) = vm.heap.try_new_instance(class, num_fields) else {
                            fail!();
                        };
                        frame[0] = instance.into();
                        continue 'run;
                    }
                    op::CLASS => {
                        let superclass = frame[usize::from(word.a().wrapping_add(1))];
                        let Ok(class) =
                            vm.define_class(closure, frame[a], superclass, word.b(), c == 1)
                        else {
                            fail!();
                        };
                        frame[a] = class.into();
                        continue 'run;
                    }
                    op::ATTRIBUTES => {
                        let class = frame[usize::from(word.a().wrapping_add(1))];
                        if let Some(class) = class.as_object() {
                            vm.heap.class_mut(class).attributes = frame[a];
                        }
                        continue 'run;
                    }
                    op::END_MODULE => {
                        vm.last_module = word.d() as usize;
                        continue 'run;
                    }
                    op::IMPORT_VARIABLE => {
                        let name = constant(&code, word, ip);
                        let Ok(value) = vm.import_variable(name) else {
                            fail!();
                        };
                        frame[a] = value;
                        continue 'run;
                    }
                    op::METHOD | op::FOREIGN | op::CONSTRUCT_FOREIGN | op::IMPORT => {
                        if let Some(callee) = outside!(vm.run_outside(word, closure, base)) {
                            break 'enter callee;
                        }
                        frame = window(&mut stack, base);
                        continue 'run;
                    }
                    _ => unreachable!("there is no such instruction"),
                };

                let class = vm.class_of(frame[usize::from(at)]);
                (at, args, symbol, vm.find_method(class, symbol))
            };

            let receiver = frame[usize::from(at)];
            match method {
                Method::Block(closure, start) => (closure, start, base + u32::from(at)),
                Method::Primitive(method) => {
                    let argument = |number| {
                        if number <= args {
                            frame[usize::from(at.wrapping_add(number))]
                        } else {
                            Value::NULL
                        }
                    };
                    let budget = if WATCHED {
                        vm.budget_before_work()
                    } else {
                        None
                    };
                    let Ok(result) = method(vm, receiver, argument(1), argument(2)) else {
                        if WATCHED {
                            vm.undo_work(budget);
                        }
                        fail!();
                    };
                    frame[usize::from(at)] = result;
                    continue 'run;
                }
                Method::CallFn => {
                    let Ok((closure, start)) = vm.callee(receiver, args) else {
                        fail!();
                    };
                    (closure, start, base + u32::from(at))
                }
                Method::Switch(action) => {
                    count!();
                    let argument = if args == 0 {
                        Value::NULL
                    } else {
                        frame[usize::from(at.wrapping_add(1))]
                    };
                    if vm.heap.should_collect() {
                        collect!();
                    }
                    let (top, values) = (base as usize + usize::from(at) + 1, [receiver, argument]);
                    switch!(vm.switch(&mut stack, here!(), top, action, values));
                }
                Method::GetField(field) => {
                    let Some(result) = vm.get_field(receiver, field) else {
                        fail!();
                    };
                    frame[usize::from(at)] = result;
                    continue 'run;
                }
                Method::SetField(field) => {
                    let value = frame[usize::from(at.wrapping_add(1))];
                    if vm.set_field(receiver, field, value).is_none() {
                        fail!();
                    }
                    frame[usize::from(at)] = value;
                    continue 'run;
                }
                // Calls to `super` already failed if there is no method.
                Method::Foreign(_) | Method::None => {
                    count!();
                    let first = base + u32::from(at);
                    switch!(Some(vm.call_foreign(
                        &mut stack,
                        here!(),
                        method,
                        symbol,
                        first,
                        args
                    )));
                }
            }
        };

        if vm.heap.should_collect() {
            collect!();
        }
        if vm.frames.len() == vm.frames.capacity() && vm.grow_frames().is_err() {
            fail!();
        }
        let size = callee_base as usize + WINDOW;
        if stack.len() < size && vm.grow_stack(&mut stack, size).is_err() {
            fail!();
        }
        // This comes last, as the instruction runs again if there was no memory above.
        count!();
        vm.frames.push(here!());
        closure = callee;
        ip = start as usize;
        base = callee_base;
        if WATCHED {
            line = watch::NO_LINE_YET;
        }
        frame = window(&mut stack, base);
    };

    vm.program.code = code;
    vm.stack = stack;
    result.map_err(|Raised| Frame {
        closure,
        ip: ip as u32,
        base,
    })
}
