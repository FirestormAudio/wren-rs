//! What instructions do that define classes, methods and functions, and the rest
//! that would only get in the way in the interpreter loop.

use alloc::format;
use alloc::vec::Vec;

use crate::bytecode::{op, Word};
use crate::error::StackFrame;
use crate::heap::{Class, Closure, Method, Upvalue};
use crate::host::ForeignBody;
use crate::loader::{Capture, WINDOW};
use crate::modules::ALLOCATE;
use crate::value::{Id, Value};
use crate::vm::{ForeignMethod, FunctionId, Raised, Vm};

/// The instruction that returns the value of a slot.
fn return_slot(slot: u8) -> Word {
    Word::new(op::RETURN, slot, 0, 0, 0)
}

/// The most fields an instance can have.
const MAX_FIELDS: usize = 255;

/// A function to call: its closure, where its code starts, and the stack slot of its
/// receiver.
type Callee = (Id<Closure>, u32, u32);

impl Vm {
    /// Run an instruction that needs the code and the stack in the VM, which are
    /// otherwise the interpreter's. May return a function to call next.
    #[cold]
    #[inline(never)]
    pub(crate) fn run_outside(
        &mut self,
        word: Word,
        closure: Id<Closure>,
        base: u32,
    ) -> Result<Option<Callee>, Raised> {
        let first = base as usize;
        match word.op() {
            op::METHOD => {
                let a = first + usize::from(word.a());
                let (method, class) = (self.stack[a], self.stack[a + 1]);
                self.define_method(closure, class, word.b() == 1, word.d() as u16, method)?;
            }
            op::FOREIGN => {
                self.stack[first] = self.call_foreign_body(word.d(), closure, base, word.b())?;
                self.check_loop()?;
            }
            op::CONSTRUCT_FOREIGN => {
                let class = self.stack[first].as_object::<Class>();
                let Some(allocate) = class.and_then(|class| self.heap.class(class).allocate) else {
                    return self.raise("Only foreign classes can construct foreign objects.");
                };
                self.stack[first] = self.call_foreign_body(allocate, closure, base, word.b())?;
            }
            op::IMPORT => {
                let slot = base + word.d();
                let import = self.import(closure, slot as usize)?;
                return Ok(import.map(|(closure, start)| (closure, start, slot)));
            }
            _ => unreachable!("the interpreter runs the others"),
        }
        Ok(None)
    }

    /// The closure that `Fn.call` calls, and where its code starts.
    #[inline(always)]
    pub(crate) fn callee(
        &mut self,
        receiver: Value,
        args: u8,
    ) -> Result<(Id<Closure>, u32), Raised> {
        let Some(closure) = receiver.as_object::<Closure>() else {
            return self.raise("Only functions can be called.");
        };
        let function = &self.functions[self.heap.closure(closure).function.0 as usize];
        if args < function.arity {
            return self.raise("Function expects more arguments.");
        }
        Ok((closure, function.start))
    }

    /// Create a closure in the function `outer`, whose slots start at `base`.
    pub(crate) fn new_closure(
        &mut self,
        function: FunctionId,
        outer: Id<Closure>,
        base: u32,
    ) -> Id<Closure> {
        let count = self.functions[function.0 as usize].captures.len();
        let mut upvalues = Vec::with_capacity(count);
        for number in 0..count {
            let capture = self.functions[function.0 as usize].captures[number];
            upvalues.push(match capture {
                Capture::Local(slot) => self.capture(base + slot),
                Capture::Upvalue(upvalue) => {
                    self.heap.closure(outer).upvalues[usize::from(upvalue)]
                }
            });
        }
        self.heap.new_closure(Closure {
            function,
            upvalues: upvalues.into(),
        })
    }

    /// The upvalue for a stack slot. Closures that capture the same variable share
    /// it.
    fn capture(&mut self, slot: u32) -> Id<Upvalue> {
        let mut position = self.open_upvalues.len();
        while position > 0 {
            let upvalue = self.open_upvalues[position - 1];
            match self.open_slot(upvalue) {
                Some(open) if open == slot => return upvalue,
                Some(open) if open > slot => position -= 1,
                _ => break,
            }
        }
        let upvalue = self.heap.new_upvalue(Upvalue::Open {
            fiber: self.fiber,
            slot,
        });
        self.open_upvalues.insert(position, upvalue);
        upvalue
    }

    fn open_slot(&self, upvalue: Id<Upvalue>) -> Option<u32> {
        match *self.heap.upvalue(upvalue) {
            Upvalue::Open { slot, .. } => Some(slot),
            Upvalue::Closed(_) => None,
        }
    }

    /// Move variables of the running fiber out of its stack, from slot `first` on.
    pub(crate) fn close_upvalues(&mut self, stack: &[Value], first: u32) {
        while let Some(&upvalue) = self.open_upvalues.last() {
            if let Some(slot) = self.open_slot(upvalue) {
                if slot < first {
                    break;
                }
                *self.heap.upvalue_mut(upvalue) = Upvalue::Closed(stack[slot as usize]);
            }
            self.open_upvalues.pop();
        }
    }

    /// `outer` is the running function.
    #[inline(never)]
    pub(crate) fn define_class(
        &mut self,
        outer: Id<Closure>,
        name: Value,
        superclass: Value,
        num_fields: u8,
        is_foreign: bool,
    ) -> Result<Id<Class>, Raised> {
        let superclass = self.check_superclass(name, superclass, num_fields, is_foreign)?;
        let class = self.new_class(name, superclass, num_fields);
        #[cfg(feature = "debugger")]
        {
            let module = &self.program.modules[self.module_of(outer)];
            self.heap.class_mut(class).fields = module.fields.get(&self.text(name)).cloned();
        }
        if is_foreign {
            let allocate = match self.find_foreign(outer, name, true, ALLOCATE) {
                Some(allocate) => ForeignBody::BuiltIn(allocate),
                None => match self.find_bound_class(outer, name) {
                    Some(binding) => ForeignBody::Construct(binding),
                    None => ForeignBody::BuiltIn(no_objects),
                },
            };
            self.heap.class_mut(class).allocate = Some(self.program.add_foreign(allocate));
        }
        Ok(class)
    }

    /// The foreign method for a class in the module of the function `outer`.
    fn find_foreign(
        &self,
        outer: Id<Closure>,
        class: Value,
        is_static: bool,
        signature: &str,
    ) -> Option<ForeignMethod> {
        let module = &self.program.modules[self.module_of(outer)];
        (module.find_foreign?)(&self.text(class), is_static, signature)
    }

    fn check_superclass(
        &mut self,
        name: Value,
        superclass: Value,
        num_fields: u8,
        is_foreign: bool,
    ) -> Result<Id<Class>, Raised> {
        let class = self.text(name);
        let Some(superclass) = superclass.as_object::<Class>() else {
            return self.raise(&format!(
                "Class '{class}' cannot inherit from a non-class object."
            ));
        };
        let core = &self.core;
        let sealed = [
            core.class,
            core.fiber,
            core.function,
            core.list,
            core.map,
            core.range,
            core.string,
            core.bool,
            core.null,
            core.num,
        ];
        let parent = self.heap.class(superclass);
        if sealed.contains(&superclass) {
            let parent = self.text(parent.name);
            return self.raise(&format!(
                "Class '{class}' cannot inherit from built-in class '{parent}'."
            ));
        }
        if parent.allocate.is_some() {
            let parent = self.text(parent.name);
            return self.raise(&format!(
                "Class '{class}' cannot inherit from foreign class '{parent}'."
            ));
        }
        if is_foreign && parent.num_fields > 0 {
            return self.raise(&format!(
                "Foreign class '{class}' may not inherit from a class with fields."
            ));
        }
        if usize::from(parent.num_fields) + usize::from(num_fields) > MAX_FIELDS {
            return self.raise(&format!(
                "Class '{class}' may not have more than 255 fields, including inherited ones."
            ));
        }
        Ok(superclass)
    }

    /// `method` is a closure, or the signature of a foreign method. `outer` is the
    /// running function.
    fn define_method(
        &mut self,
        outer: Id<Closure>,
        class: Value,
        is_static: bool,
        symbol: u16,
        method: Value,
    ) -> Result<(), Raised> {
        let Some(mut class) = class.as_object::<Class>() else {
            return self.raise("Only classes have methods.");
        };
        let name = self.heap.class(class).name;
        if is_static {
            class = self.class_of(class.into());
        }
        let Some(closure) = method.as_object::<Closure>() else {
            let signature = self.text(method);
            let built_in = self.find_foreign(outer, name, is_static, &signature);
            let method = match built_in {
                Some(method) => Some(ForeignBody::BuiltIn(method)),
                None => self.find_bound_method(outer, name, is_static, &signature),
            };
            if let Some(ForeignBody::Plain(method)) = method {
                self.set_method(class, symbol, Method::Foreign(method));
                return Ok(());
            }
            if let Some(method) = method {
                let function = self.foreign_function(method, arity(&signature));
                let start = self.functions[function.0 as usize].start;
                let closure = self.heap.new_closure(Closure {
                    function,
                    ..Closure::default()
                });
                self.set_method(class, symbol, Method::Block(closure, start));
                return Ok(());
            }
            let module = &self.program.modules[self.module_of(outer)].name;
            let message = format!(
                "Could not find foreign method '{signature}' for class {} in module '{}'.",
                self.text(self.heap.class(class).name),
                module.as_deref().unwrap_or_default(),
            );
            return self.raise(&message);
        };
        let function = self.heap.closure(closure).function;
        let superclass = self.heap.class(class).superclass.unwrap_or(class);
        let function = self.bind(function, superclass);
        self.heap.closure_mut(closure).function = function;
        let function = &self.functions[function.0 as usize];
        let code = &self.program.code[function.start as usize..];
        let method = match code[0].op() {
            // The debugger can stop in it.
            _ if function.is_debugged() => Method::Block(closure, function.start),
            op::FIELD if code[0].b() == 0 && code[1] == return_slot(code[0].a()) => {
                Method::GetField(code[0].c())
            }
            op::SET_FIELD
                if code[0].a() == 0
                    && code[0].b() == 1
                    && function.arity == 1
                    && code[1] == return_slot(1) =>
            {
                Method::SetField(code[0].c())
            }
            _ => Method::Block(closure, function.start),
        };
        self.set_method(class, symbol, method);
        Ok(())
    }

    /// Collect garbage while the function `closure` runs, whose slots start at
    /// `base`. An error if there still are too many objects afterwards.
    #[cold]
    #[inline(never)]
    pub(crate) fn collect_garbage(
        &mut self,
        closure: Id<Closure>,
        base: u32,
    ) -> Result<(), Raised> {
        let function = &self.functions[self.heap.closure(closure).function.0 as usize];
        let size = (base as usize + WINDOW.max(function.num_slots as usize)).min(self.stack.len());
        // Slots that are not in use anymore may still hold values. Marking those as
        // well, and clearing the slots after them, makes sure that no slot ever
        // refers to an object that was collected.
        let (used, unused) = self.stack.split_at_mut(size);
        unused.fill(Value::NULL);
        self.spare_stack.clear();

        let Self {
            heap,
            program,
            core,
            error,
            frames,
            open_upvalues,
            fiber,
            host,
            ..
        } = self;
        heap.collect(|heap| {
            Self::mark_core(heap, core, *error);
            heap.mark(closure.into());
            heap.mark((*fiber).into());
            host.mark(heap);
            for frame in frames {
                heap.mark(frame.closure.into());
            }
            for &upvalue in &*open_upvalues {
                heap.mark_upvalue(upvalue);
            }
            for &value in used
                .iter()
                .chain(&program.globals)
                .chain(&program.constants)
            {
                heap.mark(value);
            }
        });
        if self.heap.size() > self.config.max_heap_size {
            return self.raise("Out of memory.");
        }
        Ok(())
    }

    /// The calls that led to an error, innermost first. As in upstream, methods of
    /// built-in classes are left out.
    pub(crate) fn stack_trace(&self) -> Vec<StackFrame> {
        let frames = self.frames.iter().rev();
        frames
            .filter_map(|frame| {
                let function = self.heap.closure(frame.closure).function;
                let function = &self.functions[function.0 as usize];
                Some(StackFrame {
                    module: self.program.modules[function.module].name.clone()?,
                    // `ip` is after the instruction that failed, except if
                    // `Fiber.transferError` aborted a fiber before it started.
                    line: self.program.lines[(frame.ip - 1).max(function.start) as usize],
                    function: function.name.clone(),
                })
            })
            .collect()
    }
}

/// The number of parameters in a signature such as `[_]=(_)`. Names can have
/// underscores as well.
pub(crate) fn arity(signature: &str) -> u8 {
    let start = signature.find(['(', '[']).unwrap_or(signature.len());
    let parameters = signature[start..].bytes().filter(|&byte| byte == b'_');
    parameters.count() as u8
}

/// Creates the objects of a foreign class that the program does not provide.
fn no_objects(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let name = args[0].as_object().map(|class| vm.heap.class(class).name);
    let name = vm.text(name.unwrap_or(Value::NULL));
    vm.raise(&format!("Could not find foreign class '{name}'."))
}
