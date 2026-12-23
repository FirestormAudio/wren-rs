//! The state of a VM.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;
use core::mem::take;

use wren_compiler::CompileError;

use crate::builtins;
use crate::fibers::Fiber;
use crate::heap::{
    Class, Closure, Foreign, Heap, Instance, Limits, Method, Shortage, Str, Upvalue,
};
use crate::host::{Bindings, Host};
use crate::interpreter::Frame;
use crate::loader::{Function, Program};
use crate::symbols::Symbols;
use crate::value::{Id, Kind, Value};

/// Receives text, which may not be valid UTF-8.
pub type WriteFn = Box<dyn FnMut(&[u8])>;

/// Gets the name of the importing module and the name in the `import`. Returns the
/// name of the module that is meant, or `None` if there can't be one.
pub type ResolveModuleFn = Box<dyn FnMut(&str, &str) -> Option<String>>;

/// Returns the source code of the module with this name, if there is one.
pub type LoadModuleFn = Box<dyn FnMut(&str) -> Option<String>>;

/// Receives a compile error.
pub type CompileErrorFn = Box<dyn FnMut(&CompileError)>;

/// What a VM needs from the program it is part of.
pub struct Config {
    /// Receives what scripts print.
    pub write: WriteFn,
    /// The foreign classes that scripts can declare.
    pub bindings: Bindings,
    /// Data of the program that foreign methods need. See [`Vm::state`].
    pub state: Option<Box<dyn Any>>,
    /// Finds out which module an `import` refers to. Without it, a module has the
    /// same name everywhere.
    pub resolve_module: Option<ResolveModuleFn>,
    /// Loads a module that is imported for the first time. Without it, or if it
    /// returns `None`, there are the modules with [`Config::bindings`], and those
    /// that are part of the VM.
    pub load_module: Option<LoadModuleFn>,
    /// Receives the errors in code that a script imports, or compiles with the
    /// module `meta`. The script itself only learns that there were some.
    pub compile_error: CompileErrorFn,
    /// Returns the time in seconds, for `System.clock`.
    pub clock: fn() -> f64,
    /// The heap size at which garbage is first collected, in bytes.
    pub initial_heap_size: usize,
    /// Garbage is never collected while the heap is smaller than this.
    pub min_heap_size: usize,
    /// How much the heap may grow before garbage is collected again, in percent
    /// of what was in use after the last time.
    pub heap_growth_percent: usize,
    /// The most memory that the VM may use, in bytes. A script that needs more fails
    /// with "Out of memory.", or "Stack overflow." if that is for calls. The VM works
    /// afterwards. A new VM needs about 120 KB on 32-bit systems and 170 KB on 64-bit
    /// ones, and more than twice as much while it is created, which has no limit.
    ///
    /// This counts objects, stacks, code, and the names of variables and methods. Names
    /// are never freed, and there can be 65536 different ones of methods. So a script
    /// that compiles code with the module `meta` can use those up for all later ones:
    /// after scripts that you don't trust, create a new VM.
    ///
    /// The following can exceed the limit:
    ///
    /// - some small objects, such as error messages, and what is allocated once per
    ///   fiber or chunk of objects: up to about 40 KB,
    /// - what garbage collection needs: up to 4 KB or 1/32 of the memory in use,
    ///   whichever is more, and another 1/256,
    /// - compiling code with errors in most lines: up to half of what compiling it
    ///   needs, which is about 360 bytes for each token,
    /// - values that Rust code creates, also in foreign methods: up to 1/8 of the
    ///   limit, before that is the error "Out of memory." too,
    /// - the copy of an error in [`crate::RuntimeError`],
    /// - handles, and memory that foreign objects refer to. Only the size of their
    ///   type is counted,
    /// - what the allocator needs for itself, and the memory of the functions in this
    ///   configuration, which include the source code that they return.
    ///
    /// Memory can also be unavailable because it is split into parts that are too
    /// small, as objects are never moved. So a script that needs almost all of it can
    /// fail with a limit that is larger than one that it works with. To make this rare,
    /// garbage is collected at the latest when half of what was free after the last
    /// time is in use, whatever the other settings say. A script also fails if less than
    /// 1/64 of the limit is free after a collection.
    ///
    /// If the allocator has no memory for something large, that is the same error.
    pub max_heap_size: usize,
    /// The deepest that calls can be nested in one fiber. By default, that is a
    /// million, so that usually the memory is the limit. Every call needs 12 bytes,
    /// and 8 for each variable and temporary value.
    pub max_call_depth: usize,
    /// How many foreign methods can wait for a call of Wren code at the same time.
    /// On a 64-bit computer, each one needs about 2 KB of the thread's stack, but
    /// 55 KB if this crate is compiled without optimizations.
    pub max_nested_calls: usize,
    /// How deep the source code may nest, for the native stack that compiling takes:
    /// up to 40 KB, plus 100 KB for each 1000 on 64-bit targets, or 75 KB on 32-bit
    /// ARM. It is half as much again if panics unwind, and six times as much without
    /// optimization. A pair of parentheses counts as 7, and a function as up to 25.
    pub max_code_nesting: usize,
    /// Where `Random.new()` of the module `random` starts. With the same number, a new
    /// VM always gives the same sequences. With `None` they depend on `clock`, and also
    /// on random numbers of the system if this crate has the feature `std`. Without
    /// both, every VM gives the same sequences, so set this on a device without a clock:
    /// for example to the noise of an analog input.
    #[cfg(feature = "random")]
    pub random_seed: Option<u64>,
    /// Load all code so that a debugger that is attached later knows the variables and
    /// lines in it. See [`Vm::attach_debugger`]. This needs more memory, and the code is
    /// slower, also if there never is a debugger.
    #[cfg(feature = "debugger")]
    pub debug_info: bool,
    /// Measure with `clock` how long garbage collection takes, for
    /// [`Vm::stats`].
    pub time_collections: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            write: Box::new(|_| ()),
            bindings: Bindings::new(),
            state: None,
            resolve_module: None,
            load_module: None,
            compile_error: Box::new(|_| ()),
            clock: || 0.0,
            initial_heap_size: 10 << 20,
            min_heap_size: 1 << 20,
            heap_growth_percent: 50,
            max_heap_size: usize::MAX,
            #[cfg(feature = "random")]
            random_seed: None,
            #[cfg(feature = "debugger")]
            debug_info: false,
            max_call_depth: 1_000_000,
            max_nested_calls: 20,
            max_code_nesting: 2000,
            time_collections: false,
        }
    }
}

/// How a VM used memory so far.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Stats {
    /// The most memory in use, in bytes, including garbage. This counts the same as
    /// [`Config::max_heap_size`].
    pub peak_heap_size: usize,
    /// How often garbage was collected.
    pub collections: usize,
    /// The time spent on that in seconds, if [`Config::time_collections`] is set.
    pub total_pause: f64,
    /// The time the slowest collection took in seconds, if
    /// [`Config::time_collections`] is set.
    pub longest_pause: f64,
}

/// An instruction failed. The error is in [`Vm::error`], unless there is a
/// [`Shortage`]. Then nothing was changed yet, and the interpreter tries it again
/// after collecting garbage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Raised;

/// A built-in method, called with the receiver and up to two arguments. Missing
/// arguments are `null`.
///
/// Garbage is not collected while it runs.
pub(crate) type Primitive = fn(&mut Vm, Value, Value, Value) -> Result<Value, Raised>;

/// A foreign method, called with the receiver and all arguments. For a static
/// method, the receiver is the class.
///
/// Garbage is not collected while it runs. If there is a [`Shortage`], it is called
/// again.
pub(crate) type ForeignMethod = fn(&mut Vm, &[Value]) -> Result<Value, Raised>;

/// Index in [`Vm::functions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct FunctionId(pub(crate) u32);

/// The built-in classes that the VM refers to.
#[derive(Clone, Copy)]
pub(crate) struct CoreClasses {
    pub(crate) object: Id<Class>,
    pub(crate) class: Id<Class>,
    pub(crate) object_metaclass: Id<Class>,
    pub(crate) bool: Id<Class>,
    pub(crate) fiber: Id<Class>,
    pub(crate) function: Id<Class>,
    pub(crate) list: Id<Class>,
    pub(crate) map: Id<Class>,
    pub(crate) null: Id<Class>,
    pub(crate) num: Id<Class>,
    pub(crate) range: Id<Class>,
    pub(crate) string: Id<Class>,
    pub(crate) system: Id<Class>,
}

/// Errors that must not need memory, as strings.
#[derive(Clone, Copy)]
pub(crate) struct Messages {
    pub(crate) out_of_memory: Value,
    pub(crate) stack_overflow: Value,
}

impl Messages {
    /// The error for a shortage that a collection doesn't end.
    pub(crate) fn of(&self, shortage: Shortage) -> Value {
        if shortage.is_stack {
            self.stack_overflow
        } else {
            self.out_of_memory
        }
    }
}

/// Runs Wren code.
pub struct Vm {
    /// This and `host` are boxes, as the interpreter is slower if the fields that it
    /// uses are far apart.
    pub(crate) config: Box<Config>,
    pub(crate) heap: Heap,
    pub(crate) symbols: Symbols,
    pub(crate) core: CoreClasses,
    pub(crate) functions: Vec<Function>,
    pub(crate) program: Program,
    /// The slots of all functions that are running, and some more. While the
    /// interpreter runs, it has this and the code to itself.
    pub(crate) stack: Vec<Value>,
    /// The functions that are waiting for the one that runs.
    pub(crate) frames: Vec<Frame>,
    pub(crate) open_upvalues: OpenUpvalues,
    /// The one that runs. Its stack, frames and open upvalues are those above.
    pub(crate) fiber: Id<Fiber>,
    /// A stack that is not in use. What it contains has no meaning.
    pub(crate) spare_stack: Vec<Value>,
    /// The error that a script raised, or `null`.
    pub(crate) error: Value,
    /// The function in which it was, while no code runs.
    pub(crate) failed: Option<Frame>,
    pub(crate) messages: Messages,
    pub(crate) host: Box<Host>,
    /// The module that was imported last, as an index in [`Program::modules`].
    pub(crate) last_module: usize,
    /// A random number of the system, if there is one, and once it is needed.
    #[cfg(feature = "random")]
    pub(crate) system_seed: Option<u64>,
    /// How many random number generators got a seed from the VM.
    #[cfg(feature = "random")]
    pub(crate) random_seeds: u64,
}

impl Vm {
    /// Create a VM whose built-in classes have their primitive methods, but not
    /// those written in Wren.
    #[cfg(test)]
    pub(crate) fn bare(config: Config) -> Self {
        let mut vm = Self::with_object(config);
        for (name, slot) in CORE_CLASSES {
            let name = vm.heap.string(name.as_bytes());
            let class = vm.new_class(name, vm.core.object, 0);
            *slot(&mut vm.core) = class.expect("there is no limit yet");
        }
        builtins::install(&mut vm);
        vm.heap.set_max(vm.config.max_heap_size);
        vm
    }

    /// Create a VM with all built-in classes.
    pub(crate) fn with_core(config: Config) -> Self {
        let mut vm = Self::with_object(config);
        let core = vm.module(None);
        for class in [vm.core.object, vm.core.class, vm.core.object_metaclass] {
            let name = vm.text(vm.heap.class(class).name);
            vm.program.define(core, &name, class.into());
        }
        let function = vm.load(core, include_str!("core.wren"), false);
        let function = function.expect("the core module compiles");
        vm.run_function(function).expect("the core module runs");
        for (name, slot) in CORE_CLASSES {
            let class = vm.program.variable(core, name);
            *slot(&mut vm.core) = class
                .and_then(Value::as_object)
                .expect("the core module defines the class");
        }
        builtins::install(&mut vm);
        vm.add_stub();
        vm.heap.set_max(vm.config.max_heap_size);
        vm
    }

    /// Create a VM with only `Object`, `Class`, and the metaclass of `Object`.
    fn with_object(mut config: Config) -> Self {
        let mut heap = Heap::new(Limits {
            initial: config.initial_heap_size,
            min: config.min_heap_size,
            growth: config.heap_growth_percent,
            // The limit is for scripts.
            max: usize::MAX,
        });
        if config.time_collections {
            heap.time_collections(config.clock);
        }

        // These three refer to each other.
        let mut define = |name: &str| {
            let name = heap.string(name.as_bytes());
            heap.new_class(Class {
                name,
                ..Class::default()
            })
        };
        let object = define("Object");
        let class = define("Class");
        let object_metaclass = define("Object metaclass");
        heap.class_mut(object).metaclass = Some(object_metaclass);
        heap.class_mut(object_metaclass).metaclass = Some(class);
        heap.class_mut(class).metaclass = Some(class);

        let fiber = heap.new_fiber(Fiber::default());
        let messages = Messages {
            out_of_memory: heap.string(b"Out of memory."),
            stack_overflow: heap.string(b"Stack overflow."),
        };
        let stub = heap.new_closure(Closure::default());
        let host = Box::new(Host::new(take(&mut config.bindings), stub));
        let mut vm = Self {
            config: Box::new(config),
            heap,
            symbols: Symbols::new(),
            // The core module defines the others.
            core: CoreClasses {
                object,
                class,
                object_metaclass,
                bool: class,
                fiber: class,
                function: class,
                list: class,
                map: class,
                null: class,
                num: class,
                range: class,
                string: class,
                system: class,
            },
            functions: Vec::new(),
            program: Program::default(),
            stack: Vec::new(),
            frames: Vec::new(),
            open_upvalues: Vec::new(),
            fiber,
            spare_stack: Vec::new(),
            error: Value::NULL,
            failed: None,
            messages,
            host,
            last_module: 0,
            #[cfg(feature = "random")]
            system_seed: None,
            #[cfg(feature = "random")]
            random_seeds: 0,
        };
        // A subclass copies the methods, so the superclass needs them first.
        builtins::object::install_object(&mut vm);
        vm.copy_methods(class, object);
        builtins::object::install_class(&mut vm);
        vm.copy_methods(object_metaclass, class);
        builtins::object::install_object_metaclass(&mut vm);
        vm
    }

    /// Make `superclass` the superclass of a class without methods.
    fn copy_methods(&mut self, class: Id<Class>, superclass: Id<Class>) {
        let methods = self.heap.class(superclass).methods.clone();
        let size = methods.capacity() * size_of::<Method>();
        let class = self.heap.class_mut(class);
        class.superclass = Some(superclass);
        class.methods = methods;
        self.heap.resized(0, size);
    }

    /// How this VM used memory so far.
    pub fn stats(&self) -> Stats {
        self.heap.stats()
    }

    /// Create a class and its metaclass.
    pub(crate) fn new_class(
        &mut self,
        name: Value,
        superclass: Id<Class>,
        num_fields: u8,
    ) -> Result<Id<Class>, Raised> {
        // Each of the tables of methods and the slots could fit where not all do.
        let methods = [superclass, self.core.class].map(|id| self.heap.class(id).methods.len());
        let size = (methods[0] + methods[1]) * size_of::<Method>();
        let name_len = self.bytes(name).map_or(0, <[u8]>::len);
        let size = size + name_len + self.heap.chunks_for_class();
        self.heap.check_available(size)?;
        let metaclass_name = self.string_with(b"", name, b" metaclass")?;
        // Metaclasses inherit from Class, not from each other.
        let metaclass = self.inherit(metaclass_name, self.core.class, self.core.class, 0)?;
        self.inherit(name, superclass, metaclass, num_fields)
    }

    /// Create a class with the methods of its superclass.
    fn inherit(
        &mut self,
        name: Value,
        superclass: Id<Class>,
        metaclass: Id<Class>,
        num_fields: u8,
    ) -> Result<Id<Class>, Raised> {
        let count = self.heap.class(superclass).methods.len();
        let mut methods = self.heap.with_capacity(count)?;
        self.spend_work(count * size_of::<Method>());
        let parent = self.heap.class(superclass);
        methods.extend_from_slice(&parent.methods);
        let num_fields = parent.num_fields + num_fields;
        self.heap.try_new_class(Class {
            name,
            superclass: Some(superclass),
            metaclass: Some(metaclass),
            num_fields,
            methods,
            ..Class::default()
        })
    }

    pub(crate) fn set_method(
        &mut self,
        class: Id<Class>,
        symbol: u16,
        method: Method,
    ) -> Result<(), Raised> {
        let index = usize::from(symbol);
        if self.heap.class(class).methods.len() <= index {
            let mut methods = take(&mut self.heap.class_mut(class).methods);
            let mut result = Ok(());
            if methods.capacity() <= index {
                // Not more than all methods need that have a name now.
                let spare = (index + index / 8).min(self.symbols.len());
                result = self.heap.reserve(&mut methods, spare.max(index + 1));
                if result.is_err() {
                    self.heap.take_shortage();
                    result = self.heap.reserve(&mut methods, index + 1);
                }
            }
            if result.is_ok() {
                self.spend_work((index + 1 - methods.len()) * size_of::<Method>());
                methods.resize(index + 1, Method::None);
            }
            self.heap.class_mut(class).methods = methods;
            result?;
        }
        self.heap.class_mut(class).methods[index] = method;
        Ok(())
    }

    /// Give a built-in class a method. There is no limit then.
    pub(crate) fn install(&mut self, class: Id<Class>, signature: &str, method: Method) {
        let symbol = self.symbols.intern(signature);
        let result = self.set_method(class, symbol, method);
        result.expect("there is enough memory");
    }

    /// Give a class a built-in method, such as `add(_)`.
    pub(crate) fn primitive(&mut self, class: Id<Class>, signature: &str, method: Primitive) {
        self.install(class, signature, Method::Primitive(method));
    }

    /// Give a class a built-in static method.
    pub(crate) fn static_primitive(&mut self, class: Id<Class>, name: &str, method: Primitive) {
        if let Some(metaclass) = self.heap.class(class).metaclass {
            self.primitive(metaclass, name, method);
        }
    }

    #[inline(always)]
    pub(crate) fn class_of(&self, value: Value) -> Id<Class> {
        if let Some(id) = value.as_object::<Instance>() {
            return self.heap.instance_class(id);
        }
        if value.is_number() {
            return self.core.num;
        }
        match value.kind() {
            Some(Kind::Instance) => self.core.object,
            Some(Kind::Class) => match value.as_object::<Class>() {
                Some(id) => self.heap.class(id).metaclass.unwrap_or(self.core.class),
                None => self.core.object,
            },
            Some(Kind::String) => self.core.string,
            Some(Kind::List) => self.core.list,
            Some(Kind::Range) => self.core.range,
            Some(Kind::Closure) => self.core.function,
            Some(Kind::Map) => self.core.map,
            Some(Kind::Fiber) => self.core.fiber,
            Some(Kind::Foreign) => {
                let object = value.as_object::<Foreign>();
                let class = object.and_then(|id| self.heap.foreign(id).class);
                class.unwrap_or(self.core.object)
            }
            None if value == Value::NULL => self.core.null,
            None => self.core.bool,
        }
    }

    /// The bytes of a string.
    pub(crate) fn bytes(&self, value: Value) -> Option<&[u8]> {
        Some(&self.heap.str(value.as_object()?).bytes)
    }

    /// Raise an error with this message.
    #[cold]
    pub(crate) fn raise<T>(&mut self, message: &str) -> Result<T, Raised> {
        self.error = self.heap.string(message.as_bytes());
        Err(Raised)
    }

    /// Raise an error about an argument. Formats the message out of line, so that
    /// checking arguments is fast.
    #[cold]
    #[inline(never)]
    fn raise_argument<T>(&mut self, what: &str, problem: &str) -> Result<T, Raised> {
        self.raise(&format!("{what} {problem}"))
    }

    /// Check that an argument is a number. `what` is its name in the error.
    #[inline(always)]
    pub(crate) fn expect_number(&mut self, value: Value, what: &str) -> Result<f64, Raised> {
        match value.as_number() {
            Some(number) => Ok(number),
            None => self.raise_argument(what, "must be a number."),
        }
    }

    /// Check that an argument is a whole number.
    #[inline(always)]
    pub(crate) fn expect_integer(&mut self, value: Value, what: &str) -> Result<f64, Raised> {
        let number = self.expect_number(value, what)?;
        if libm::trunc(number) == number {
            Ok(number)
        } else {
            self.raise_argument(what, "must be an integer.")
        }
    }

    /// Check that an argument is an index less than `count`. Negative ones count
    /// from the end.
    #[inline(always)]
    pub(crate) fn expect_index(
        &mut self,
        value: Value,
        count: usize,
        what: &str,
    ) -> Result<usize, Raised> {
        let mut index = self.expect_integer(value, what)?;
        if index < 0.0 {
            index += count as f64;
        }
        if index >= 0.0 && index < count as f64 {
            Ok(index as usize)
        } else {
            self.raise_argument(what, "out of bounds.")
        }
    }

    /// What `Object.same` and `==` of `Object` compare. Strings and ranges are equal
    /// by content, everything else only to itself.
    ///
    /// Numbers are compared by their bits: a NaN is the same as itself, and `0` is
    /// not the same as `-0`. `==` of `Num` differs in both.
    #[inline(always)]
    pub(crate) fn same(&self, a: Value, b: Value) -> bool {
        a == b || a.is_object() && b.is_object() && self.same_content(a, b)
    }

    fn same_content(&self, a: Value, b: Value) -> bool {
        if let (Some(a), Some(b)) = (self.bytes(a), self.bytes(b)) {
            if a.len() == b.len() {
                self.spend_work(a.len());
            }
            return a == b;
        }
        if let (Some(a), Some(b)) = (a.as_object(), b.as_object()) {
            let (a, b) = (self.heap.range(a), self.heap.range(b));
            return a.from == b.from && a.to == b.to && a.inclusive == b.inclusive;
        }
        false
    }

    /// A string value.
    pub(crate) fn string(&mut self, text: &str) -> Value {
        self.heap.string(text.as_bytes())
    }

    /// A string with something before and after it.
    pub(crate) fn string_with(
        &mut self,
        prefix: &[u8],
        string: Value,
        suffix: &[u8],
    ) -> Result<Value, Raised> {
        let len = self.bytes(string).map_or(0, <[u8]>::len);
        let len = prefix.len() + len + suffix.len();
        self.spend_work(len);
        let mut sum = self.heap.with_capacity(len)?;
        for part in [prefix, self.bytes(string).unwrap_or_default(), suffix] {
            sum.extend_from_slice(part);
        }
        Ok(self.heap.try_new_str(Str::new(sum.into()))?.into())
    }

    /// The text of a string, for showing it to the user.
    pub(crate) fn text(&self, string: Value) -> String {
        String::from_utf8_lossy(self.bytes(string).unwrap_or_default()).into_owned()
    }

    /// The error as text, for reporting it to the program.
    pub(crate) fn error_text(&self) -> String {
        match self.bytes(self.error) {
            Some(_) => self.text(self.error),
            None => String::from("[error object]"),
        }
    }

    /// Mark the built-in classes.
    pub(crate) fn mark_core(heap: &mut Heap, core: &CoreClasses) {
        for class in [
            core.object,
            core.class,
            core.object_metaclass,
            core.bool,
            core.fiber,
            core.function,
            core.list,
            core.map,
            core.null,
            core.num,
            core.range,
            core.string,
            core.system,
        ] {
            heap.mark(class.into());
        }
    }
}

/// Open upvalues, sorted by the stack slot they refer to.
pub(crate) type OpenUpvalues = Vec<Id<Upvalue>>;

type CoreSlot = fn(&mut CoreClasses) -> &mut Id<Class>;

/// The classes in `core.wren` that the VM refers to.
pub(crate) const CORE_CLASSES: [(&str, CoreSlot); 10] = [
    ("Bool", |core| &mut core.bool),
    ("Fiber", |core| &mut core.fiber),
    ("Fn", |core| &mut core.function),
    ("List", |core| &mut core.list),
    ("Map", |core| &mut core.map),
    ("Null", |core| &mut core.null),
    ("Num", |core| &mut core.num),
    ("Range", |core| &mut core.range),
    ("String", |core| &mut core.string),
    ("System", |core| &mut core.system),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heap::{List, Range};

    /// What is counted when something is allocated has to be subtracted when it is
    /// freed.
    #[test]
    fn the_count_of_memory_stays_right() {
        let source = "{
            class A {
              construct new(x) {
                _x = x
              }
              x { _x }
              static deep(n) { n == 0 ? Fiber.yield([n]) : [deep(n - 1)] }
              static fail(n) { n == 0 ? null.foo : [fail(n - 1)] }
            }
            class B is A {
              construct new(x) {
                super(x)
              }
              x { super.x }
            }
            var list = (1..3000).map {|i| B.new(\"%(i)\") }.toList
            while (list.count > 10) list.removeAt(list.count - 1)
            var map = {}
            for (i in 1..2000) map[i] = Fn.new { list }
            for (i in 1..1990) map.remove(i)
            for (n in [10, 5000]) {
              for (i in 1..3) {
                var fiber = Fiber.new { A.deep(n) }
                fiber.call()
                if (i == 1) fiber.call()
                Fiber.new { A.fail(n) }.try()
              }
            }
            list.clear()
            map.clear()
          }";
        let mut vm = Vm::with_core(Config {
            initial_heap_size: 100_000,
            min_heap_size: 50_000,
            ..Config::default()
        });
        let mut after = |count| {
            for _ in 0..count {
                vm.interpret("main", source).unwrap();
            }
            vm.collect_garbage(None, true).unwrap();
            (vm.heap.memory(), vm.heap.size())
        };
        let before = after(3);
        assert_eq!(after(20), before);
    }

    #[test]
    fn values_have_the_right_class() {
        let mut vm = Vm::bare(Config::default());
        let text = vm.string("text");
        assert_eq!(vm.class_of(text), vm.core.string);
        assert_eq!(vm.class_of(Value::number(1.0)), vm.core.num);
        assert_eq!(vm.class_of(Value::NULL), vm.core.null);
        assert_eq!(vm.class_of(Value::TRUE), vm.core.bool);
        let metaclass = vm.class_of(vm.core.num.into());
        let name = vm.heap.class(metaclass).name;
        assert_eq!(vm.bytes(name), Some(&b"Num metaclass"[..]));
        assert_eq!(vm.class_of(metaclass.into()), vm.core.class);
    }

    #[test]
    fn values_are_the_same_like_in_upstream() {
        let mut vm = Vm::bare(Config::default());
        let number = Value::number;
        let nan = number(f64::NAN);
        assert!(vm.same(nan, nan));
        assert!(!vm.same(nan, number(-f64::NAN)));
        assert!(!vm.same(number(0.0), number(-0.0)));
        assert!(vm.same(number(1.0), number(1.0)));
        assert!(!vm.same(Value::NULL, Value::FALSE));

        let [a, b, c] = ["text", "text", "test"].map(|text| vm.string(text));
        assert!(vm.same(a, b) && !vm.same(a, c) && !vm.same(a, number(1.0)));

        let mut range = |from, to, inclusive| {
            Value::from(vm.heap.new_range(Range {
                from,
                to,
                inclusive,
            }))
        };
        let positive = range(0.0, 1.0, true);
        let negative = range(-0.0, 1.0, true);
        let exclusive = range(0.0, 1.0, false);
        let (nan, other_nan) = (range(f64::NAN, 1.0, true), range(f64::NAN, 1.0, true));
        assert!(vm.same(positive, negative) && !vm.same(positive, exclusive));
        assert!(vm.same(nan, nan) && !vm.same(nan, other_nan));
        assert!(!vm.same(positive, a));

        let lists = [(); 2].map(|()| Value::from(vm.heap.new_list(List::default())));
        assert!(vm.same(lists[0], lists[0]) && !vm.same(lists[0], lists[1]));
        assert!(vm.same(vm.core.num.into(), vm.core.num.into()));
        assert!(!vm.same(vm.core.num.into(), vm.core.string.into()));
    }

    #[test]
    fn indices_are_checked() {
        let mut vm = Vm::bare(Config::default());
        let mut index = |number| {
            vm.expect_index(Value::number(number), 3, "Index")
                .map_err(|Raised| vm.error_text())
        };
        assert_eq!(index(2.0), Ok(2));
        assert_eq!(index(-3.0), Ok(0));
        assert_eq!(index(3.0), Err("Index out of bounds.".into()));
        assert_eq!(index(-4.0), Err("Index out of bounds.".into()));
        assert_eq!(index(f64::INFINITY), Err("Index out of bounds.".into()));
        assert_eq!(index(0.5), Err("Index must be an integer.".into()));
        assert_eq!(index(f64::NAN), Err("Index must be an integer.".into()));
    }

    #[test]
    fn a_table_of_methods_seldom_moves() {
        let mut vm = Vm::bare(Config::default());
        let name = vm.string("A");
        let class = vm.new_class(name, vm.core.object, 0).unwrap();
        let mut sizes = std::collections::BTreeSet::new();
        let names: Vec<_> = (0..20_000)
            .map(|number| std::format!("method{number}"))
            .collect();
        // Those of a class are known when it is compiled.
        for name in &names {
            vm.symbols.intern(name);
        }
        for signature in &names {
            vm.install(
                class,
                signature,
                Method::Primitive(|_, this, _, _| Ok(this)),
            );
            sizes.insert(vm.heap.class(class).methods.capacity());
        }
        assert!(sizes.len() < 60, "{}", sizes.len());
    }

    #[test]
    fn a_table_of_methods_grows_by_little_if_there_is_no_more_memory() {
        let mut vm = Vm::bare(Config::default());
        let name = vm.string("A");
        let class = vm.new_class(name, vm.core.object, 0).unwrap();
        for number in 0..3000 {
            vm.symbols.intern(&std::format!("method{number}"));
        }
        let method = Method::Primitive(|_, this, _, _| Ok(this));
        vm.set_method(class, 1999, method).unwrap();
        vm.heap
            .set_max(vm.heap.memory() + 2100 * size_of::<Method>());
        assert!(vm.set_method(class, 2000, method).is_ok());
        assert!(!vm.heap.has_shortage());
        assert!(vm.set_method(class, 2500, method).is_err());
    }

    /// The instruction that imports a module can't run again once it has returned what
    /// to call.
    #[test]
    fn a_collection_leaves_room_for_one_more_call() {
        let mut vm = Vm::bare(Config::default());
        for count in [0, 1, 100] {
            vm.frames = Vec::with_capacity(100_000);
            let closure = vm.heap.new_closure(Closure::default());
            let frame = Frame {
                closure,
                ip: 0,
                base: 0,
            };
            vm.frames.resize(count, frame);
            vm.heap.resized(0, 100_000 * size_of::<Frame>());
            vm.collect_garbage(None, true).unwrap();
            assert!(vm.frames.capacity() < 100_000);
            assert!(vm.frames.capacity() > count, "{count}");
            vm.frames.clear();
        }
    }
}
