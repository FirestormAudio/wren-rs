//! The state of a VM.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;

use wren_compiler::CompileError;

use crate::builtins;
use crate::fibers::Fiber;
use crate::heap::{Class, Closure, Foreign, Heap, Instance, Limits, Method, Upvalue};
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
    /// The most memory that objects may use, in bytes. Using more is an error in
    /// the script.
    pub max_heap_size: usize,
    /// The deepest that calls can be nested.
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
            max_call_depth: 10_000,
            max_nested_calls: 20,
            max_code_nesting: 2000,
            time_collections: false,
        }
    }
}

/// How a VM used memory so far.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Stats {
    /// The most memory that objects used, in bytes, including garbage.
    pub peak_heap_size: usize,
    /// How often garbage was collected.
    pub collections: usize,
    /// The time spent on that in seconds, if [`Config::time_collections`] is set.
    pub total_pause: f64,
    /// The time the slowest collection took in seconds, if
    /// [`Config::time_collections`] is set.
    pub longest_pause: f64,
}

/// The error is in [`Vm::error`].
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
/// Garbage is not collected while it runs.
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
    pub(crate) host: Box<Host>,
    /// The module that was imported last, as an index in [`Program::modules`].
    pub(crate) last_module: usize,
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
            *slot(&mut vm.core) = class;
        }
        builtins::install(&mut vm);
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
        vm
    }

    /// Create a VM with only `Object`, `Class`, and the metaclass of `Object`.
    fn with_object(mut config: Config) -> Self {
        let mut heap = Heap::new(Limits {
            initial: config.initial_heap_size,
            min: config.min_heap_size,
            growth: config.heap_growth_percent,
            max: config.max_heap_size,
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
        let stub = heap.new_closure(Closure::default());
        let host = Box::new(Host::new(core::mem::take(&mut config.bindings), stub));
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
            host,
            last_module: 0,
            #[cfg(feature = "random")]
            random_seeds: 0,
        };
        // A subclass copies the methods, so the superclass needs them first.
        builtins::object::install_object(&mut vm);
        vm.inherit(class, object);
        builtins::object::install_class(&mut vm);
        vm.inherit(object_metaclass, class);
        builtins::object::install_object_metaclass(&mut vm);
        vm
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
    ) -> Id<Class> {
        let mut metaclass_name = self.bytes(name).unwrap_or_default().to_vec();
        metaclass_name.extend_from_slice(b" metaclass");
        let metaclass_name = self.heap.string(&metaclass_name);
        let metaclass = self.heap.new_class(Class {
            name: metaclass_name,
            metaclass: Some(self.core.class),
            ..Class::default()
        });
        // Metaclasses inherit from Class, not from each other.
        self.inherit(metaclass, self.core.class);
        let class = self.heap.new_class(Class {
            name,
            metaclass: Some(metaclass),
            num_fields,
            ..Class::default()
        });
        self.inherit(class, superclass);
        class
    }

    /// Make `superclass` the superclass of a class without methods.
    fn inherit(&mut self, class: Id<Class>, superclass: Id<Class>) {
        let parent = self.heap.class(superclass);
        let (methods, num_fields) = (parent.methods.clone(), parent.num_fields);
        let after = methods.capacity() * size_of::<Method>();
        let class = self.heap.class_mut(class);
        let before = class.methods.capacity() * size_of::<Method>();
        class.superclass = Some(superclass);
        class.num_fields += num_fields;
        class.methods = methods;
        self.heap.resized(before, after);
    }

    pub(crate) fn set_method(&mut self, class: Id<Class>, symbol: u16, method: Method) {
        let methods = &mut self.heap.class_mut(class).methods;
        let before = methods.capacity() * size_of::<Method>();
        let index = usize::from(symbol);
        if methods.len() <= index {
            methods.resize(index + 1, Method::None);
        }
        methods[index] = method;
        let after = methods.capacity() * size_of::<Method>();
        self.heap.resized(before, after);
    }

    /// Give a class a built-in method, such as `add(_)`.
    pub(crate) fn primitive(&mut self, class: Id<Class>, signature: &str, method: Primitive) {
        let symbol = self.symbols.intern(signature);
        self.set_method(class, symbol, Method::Primitive(method));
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

    /// Mark the built-in classes and the error.
    pub(crate) fn mark_core(heap: &mut Heap, core: &CoreClasses, error: Value) {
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
        heap.mark(error);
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
}
