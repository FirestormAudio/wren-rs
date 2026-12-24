//! Compiles source code, and translates it to what the interpreter runs.
//!
//! The compiler emits code for a stack machine. Its instructions mostly push
//! variables and constants, only for the next one to pop them. The translation
//! keeps track of what is on the stack. It delays those pushes until an
//! instruction needs the value to be on the stack, and most don't: they can name
//! the variable instead. See [`Slot`].

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::Range;

use hashbrown::HashMap;
use wren_compiler::{
    self as compiler, CompilationContext, CompileError, Compiler, FunctionPool, Instruction,
    ObjFunction, StringPool, UpvalueCapture,
};
use wren_syntax::lexer::{Lexer, TokenType};

use crate::bytecode::{immediate, op, Word, NO_CONSTANT};
#[cfg(feature = "debugger")]
use crate::debugger::{LocalName, Names};
use crate::heap::{Class, Heap, Moves};
use crate::host::ForeignBody;
use crate::modules::FindForeign;
use crate::symbols::{Symbols, OPERATORS};
use crate::value::{Id, Value};
use crate::vm::{FunctionId, Raised, Vm};

/// How many slots an instruction can address.
pub(crate) const WINDOW: usize = 256;

/// If a function needs more slots, those from here on are not addressed directly.
/// Their values take a detour through the last slots of the window, and they are
/// after those. See [`Translator::position`].
const SCRATCH: usize = WINDOW - 4;

/// The most slots that a call needs, including the receiver.
const MAX_CALL_SLOTS: usize = 17;

/// The memory that compiling needs for each token, and for each error of the lexer.
/// This is enough for all correct code we tried. Code with a syntax error in every
/// line can need half as much more.
const TOKEN_SIZE: usize = 168 + 24 * size_of::<usize>();
const ERROR_SIZE: usize = 128 + 80 * size_of::<usize>();

/// The code of all functions, and the modules.
#[derive(Default)]
pub(crate) struct Program {
    /// Each function has a range of it, which has its instructions and then its
    /// constants. Code never moves.
    pub(crate) code: Vec<Word>,
    /// The source line of each word of the code.
    pub(crate) lines: Vec<u32>,
    /// The parts of the code that no function uses, sorted.
    free: Vec<Range<u32>>,
    /// Functions were freed, but their code is not in `free` yet.
    pub(crate) has_garbage: bool,
    /// No function before this one is free.
    first_free: usize,
    /// How many functions are free, but not at the end.
    num_free: usize,
    /// The variables of all modules.
    pub(crate) globals: Vec<Value>,
    pub(crate) modules: Vec<Module>,
    /// The foreign methods that classes have.
    pub(crate) foreign_methods: Vec<ForeignBody>,
}

impl Program {
    /// Find the code that no function uses anymore.
    fn free_code(&mut self, heap: &mut Heap, functions: &mut Vec<Function>) {
        if !self.has_garbage {
            return;
        }
        while functions.last().is_some_and(Function::is_free) {
            functions.pop();
        }
        if functions.capacity() / 4 > functions.len() {
            heap.shrink_spare(functions);
        }
        self.free.clear();
        self.first_free = 0;
        self.num_free = functions.iter().filter(|it| it.is_free()).count();
        let mut used = Vec::new();
        if used.try_reserve_exact(functions.len()).is_err() {
            return;
        }
        let functions = functions.iter().filter(|function| !function.is_free());
        used.extend(functions.map(|function| function.start..function.end));
        used.sort_unstable_by_key(|range| range.start);
        let mut end = 0;
        for range in used {
            if end < range.start && self.free.try_reserve(1).is_ok() {
                self.free.push(end..range.start);
            }
            end = range.end;
        }
        self.code.truncate(end as usize);
        self.lines.truncate(end as usize);
        if self.code.capacity() / 4 > self.code.len() {
            heap.shrink_spare(&mut self.code);
            heap.shrink_spare(&mut self.lines);
        }
        self.has_garbage = false;
    }

    /// Where `count` words of code can go. They may have to be appended.
    fn find_free(&mut self, count: usize) -> Option<usize> {
        self.free.iter().position(|range| range.len() >= count)
    }

    /// Add code. Returns where it starts.
    fn add_code(&mut self, heap: &mut Heap, code: &[Word], lines: &[u32]) -> Result<u32, Raised> {
        if let Some(found) = self.find_free(code.len()) {
            let range = &mut self.free[found];
            let start = range.start;
            range.start += index(code.len());
            if range.start == range.end {
                self.free.remove(found);
            }
            let range = start as usize..start as usize + code.len();
            self.code[range.clone()].copy_from_slice(code);
            self.lines[range].copy_from_slice(lines);
            return Ok(start);
        }
        let len = self.code.len();
        if self.code.capacity() - len < code.len() {
            let capacity = self.grown(code.len());
            heap.reserve_spare(&mut self.code, capacity)?;
        }
        if self.lines.capacity() - len < code.len() {
            let capacity = self.grown(code.len());
            heap.reserve_spare(&mut self.lines, capacity)?;
        }
        self.code.extend_from_slice(code);
        self.lines.extend_from_slice(lines);
        Ok(index(len))
    }

    /// The capacity after appending code.
    fn grown(&self, count: usize) -> usize {
        self.code.len() + count.max(self.code.len() / 2)
    }

    /// How many bytes it needs to add this much code, while it grows.
    fn size_of_growth(&mut self, count: usize) -> usize {
        let room = self.code.capacity() - self.code.len();
        if room >= count || self.find_free(count).is_some() {
            return 0;
        }
        let word = size_of::<Word>() + size_of::<u32>();
        self.grown(count).saturating_mul(word)
    }

    /// The index of a foreign method. They are never freed, but there is only one of
    /// each, no matter how often a script defines its class.
    pub(crate) fn add_foreign(&mut self, heap: &mut Heap, method: ForeignBody) -> u32 {
        let methods = &mut self.foreign_methods;
        let known = methods.iter().position(|known| known.is_same(method));
        index(known.unwrap_or_else(|| {
            let before = methods.capacity();
            methods.push(method);
            let after = methods.capacity();
            let size = size_of::<ForeignBody>();
            heap.resized(before * size, after * size);
            methods.len() - 1
        }))
    }

    /// Define a variable, or set it if it exists.
    pub(crate) fn define(&mut self, module: usize, name: &str, value: Value) {
        let variables = &mut self.modules[module].variables;
        if let Some(variable) = variables.find(name) {
            self.globals[variables.slots[variable] as usize] = value;
        } else {
            variables.add(name, index(self.globals.len()));
            self.globals.push(value);
        }
    }

    /// The memory that the variables of a module use, and the values of all variables.
    fn variables_size(&self, module: usize) -> usize {
        let size = self.globals.capacity() * size_of::<Value>();
        #[cfg(feature = "debugger")]
        let size = size + self.modules[module].fields_size();
        size + self.modules[module].variables.size
    }

    /// The index of the module with this name.
    pub(crate) fn find_module(&self, name: Option<&str>) -> Option<usize> {
        self.modules
            .iter()
            .position(|it| it.name.as_deref() == name)
    }

    pub(crate) fn variable(&self, module: usize, name: &str) -> Option<Value> {
        Some(self.globals[self.variable_slot(module, name)? as usize])
    }

    /// Where in [`Program::globals`] a variable is.
    pub(crate) fn variable_slot(&self, module: usize, name: &str) -> Option<u32> {
        let variables = &self.modules[module].variables;
        Some(variables.slots[variables.find(name)?])
    }
}

/// How many words of code can run without counting for the budget.
const MAX_UNCOUNTED: usize = 100;

fn count_lines(source: &str) -> usize {
    1 + source.bytes().filter(|&byte| byte == b'\n').count()
}

/// Indices take 32 bits.
fn index(length: usize) -> u32 {
    u32::try_from(length).expect("too much code")
}

pub(crate) struct Module {
    /// `None` for the module that defines the built-in classes.
    pub(crate) name: Option<String>,
    variables: Variables,
    /// The foreign methods, if this is a module of the VM.
    pub(crate) find_foreign: Option<FindForeign>,
    /// The names of the fields of each class, without inherited ones.
    #[cfg(feature = "debugger")]
    pub(crate) fields: HashMap<String, alloc::rc::Rc<[String]>>,
}

impl Module {
    #[cfg(feature = "meta")]
    pub(crate) fn variable_names(&self) -> impl ExactSizeIterator<Item = &str> {
        self.variables.names.iter().map(String::as_str)
    }

    /// The names of the variables, and where in [`Program::globals`] they are.
    #[cfg(feature = "debugger")]
    pub(crate) fn variables(&self) -> impl Iterator<Item = (&str, u32)> {
        let names = self.variables.names.iter().map(String::as_str);
        names.zip(self.variables.slots.iter().copied())
    }

    /// About how much memory `fields` uses.
    #[cfg(feature = "debugger")]
    fn fields_size(&self) -> usize {
        let size = |name: &String| size_of::<String>() + name.len();
        let classes = self.fields.iter();
        let classes =
            classes.map(|(class, fields)| 2 * size(class) + fields.iter().map(size).sum::<usize>());
        classes.sum()
    }
}

/// The variables of a module.
#[derive(Default)]
struct Variables {
    indices: HashMap<String, usize>,
    names: Vec<String>,
    /// Where in [`Program::globals`] each variable is.
    slots: Vec<u32>,
    /// About how much memory the other fields use, in bytes.
    size: usize,
}

impl Variables {
    fn find(&self, name: &str) -> Option<usize> {
        self.indices.get(name).copied()
    }

    fn add(&mut self, name: &str, slot: u32) {
        self.indices.insert(name.into(), self.slots.len());
        self.names.push(name.into());
        self.slots.push(slot);
        self.size += 2 * (size_of::<String>() + name.len()) + 4 * size_of::<usize>();
    }
}

/// A function that closures can be made of. It is freed when there are no closures,
/// and no function that creates some.
#[derive(Default)]
pub(crate) struct Function {
    /// Where its code is in [`Program::code`].
    pub(crate) start: u32,
    /// Where its constants are, which are after its code. The first one is the
    /// superclass, if `uses_super`.
    constants: u32,
    end: u32,
    pub(crate) arity: u8,
    /// How many stack slots a call uses.
    pub(crate) num_slots: u32,
    pub(crate) captures: Box<[Capture]>,
    /// Index in [`Program::modules`].
    pub(crate) module: usize,
    pub(crate) name: String,
    /// Which of its instructions create closures, relative to `start`.
    closures: Box<[u32]>,
    uses_super: bool,
    /// The superclass of the class this is a method of, once that is known. This does
    /// not keep it alive. When it is freed, no object is left that the code could be
    /// used with, so it can be prepared for another superclass.
    superclass: Option<Id<Class>>,
    /// The number of inherited fields, which the code takes into account.
    first_field: u8,
    /// Copies of this function for methods of classes with other superclasses. This
    /// does not keep them alive.
    copies: Vec<FunctionId>,
    /// Only if it was loaded for a debugger.
    #[cfg(feature = "debugger")]
    pub(crate) names: Option<Box<Names>>,
}

impl Function {
    /// Whether it was loaded for a debugger.
    pub(crate) fn is_debugged(&self) -> bool {
        #[cfg(feature = "debugger")]
        return self.names.is_some();
        #[cfg(not(feature = "debugger"))]
        false
    }
}

impl Function {
    pub(crate) fn is_free(&self) -> bool {
        self.start == self.end
    }

    /// The memory it uses.
    pub(crate) fn size(&self) -> usize {
        let words = (self.end - self.start) as usize;
        size_of::<Self>() + words * (size_of::<Word>() + size_of::<u32>()) + self.extra()
    }

    /// The memory it uses besides its slot and its code.
    pub(crate) fn extra(&self) -> usize {
        size_of_val(&*self.captures)
            + size_of_val(&*self.closures)
            + self.name.capacity()
            + self.copies.capacity() * size_of::<FunctionId>()
            + self.names_size()
    }

    #[cfg(not(feature = "debugger"))]
    fn names_size(&self) -> usize {
        0
    }

    #[cfg(feature = "debugger")]
    fn names_size(&self) -> usize {
        self.names.as_ref().map_or(0, |names| names.size())
    }

    /// The functions it creates closures of.
    pub(crate) fn children<'a>(
        &'a self,
        program: &'a Program,
    ) -> impl Iterator<Item = FunctionId> + 'a {
        let code = &program.code[self.start as usize..self.end as usize];
        let closures = self.closures.iter();
        closures.map(move |&closure| FunctionId(code[closure as usize].d()))
    }

    /// Its constants, except for the superclass.
    pub(crate) fn constants<'a>(
        &'a self,
        program: &'a Program,
    ) -> impl Iterator<Item = Value> + 'a {
        let start = self.constants as usize + usize::from(self.uses_super);
        let words = program.code[start..self.end as usize].iter();
        words.map(|word| Value::from_bits(word.0))
    }

    /// Change the references to objects that were moved.
    pub(crate) fn change(&mut self, program: &mut Program, moves: &Moves<'_>) {
        if let Some(superclass) = &mut self.superclass {
            moves.class(superclass);
        }
        for word in &mut program.code[self.constants as usize..self.end as usize] {
            let mut constant = Value::from_bits(word.0);
            moves.value(&mut constant);
            word.0 = constant.to_bits();
        }
    }

    /// The numbers of the methods that its code calls or defines.
    pub(crate) fn symbols<'a>(&self, program: &'a Program) -> impl Iterator<Item = u16> + 'a {
        let mut code = program.code[self.start as usize..self.constants as usize].iter();
        core::iter::from_fn(move || loop {
            let word = code.next()?;
            match word.op() {
                op::CALL | op::METHOD => return Some(word.d() as u16),
                op::SUPER => {
                    code.next();
                    return Some(word.d() as u16);
                }
                op::CALL_FAR => {
                    let next = code.next()?;
                    return Some(u16::from_le_bytes([next.b(), next.c()]));
                }
                _ => (),
            }
        })
    }

    /// Forget the superclass and the copies that are about to be freed.
    pub(crate) fn forget_unused(
        &mut self,
        program: &mut Program,
        is_function_used: impl Fn(FunctionId) -> bool,
        is_class_used: impl Fn(Id<Class>) -> bool,
    ) {
        self.copies.retain(|&copy| is_function_used(copy));
        if self.superclass.is_some_and(|class| !is_class_used(class)) {
            self.superclass = None;
            if self.uses_super {
                program.code[self.constants as usize] = Word(Value::NULL.to_bits());
            }
        }
    }
}

/// Add a function with its code, whose positions are relative to its start.
fn add_function(
    heap: &mut Heap,
    program: &mut Program,
    functions: &mut Vec<Function>,
    (code, lines): (&[Word], &[u32]),
    function: Function,
) -> Result<FunctionId, Raised> {
    program.free_code(heap, functions);
    while functions
        .get(program.first_free)
        .is_some_and(|it| !it.is_free())
    {
        program.first_free += 1;
    }
    let number = program.first_free;
    if number == functions.capacity() {
        reserve_functions(heap, functions, 1)?;
    }
    let start = program.add_code(heap, code, lines)?;
    let function = Function {
        start,
        constants: start + function.constants,
        end: start + index(code.len()),
        ..function
    };
    heap.function_added(&function);
    if number == functions.len() {
        functions.push(function);
    } else {
        program.num_free -= 1;
        functions[number] = function;
    }
    Ok(FunctionId(index(number)))
}

/// Make room for more functions.
fn reserve_functions(
    heap: &mut Heap,
    functions: &mut Vec<Function>,
    count: usize,
) -> Result<(), Raised> {
    let capacity = functions.len() + count.max(functions.len() / 2);
    heap.reserve_functions(capacity)?;
    heap.reserve_spare(functions, capacity)
}

/// Why source code can't be loaded.
#[derive(Debug)]
pub(crate) enum LoadError {
    Compile(CompileError),
    OutOfMemory,
}

/// How a closure gets an upvalue when it is created.
#[derive(Clone, Copy)]
pub(crate) enum Capture {
    /// For this slot of the running function.
    Local(u32),
    /// This upvalue of the running function.
    Upvalue(u8),
}

/// What the compiler asks for.
struct Context<'a> {
    module_name: String,
    symbols: RefCell<&'a mut Symbols>,
    variables: RefCell<&'a mut Variables>,
    globals: RefCell<&'a mut Vec<Value>>,
    strings: RefCell<StringPool>,
    functions: RefCell<FunctionPool>,
    max_nesting: usize,
    is_debugged: bool,
}

impl CompilationContext for Context<'_> {
    fn new_string(&self, text: &str) -> compiler::Value {
        self.strings.borrow_mut().intern_value(text)
    }

    fn new_string_from_bytes(&self, bytes: Vec<u8>) -> compiler::Value {
        self.strings.borrow_mut().intern_bytes_value(bytes)
    }

    fn store_function(&self, function: ObjFunction) -> compiler::Value {
        compiler::Value::Function(self.functions.borrow_mut().store(function))
    }

    fn intern_method(&self, name: &str) -> u32 {
        // The compiler reports numbers that don't fit in 16 bits.
        let symbol = self.symbols.borrow_mut().try_intern(name);
        symbol.map_or(u32::MAX, u32::from)
    }

    fn find_module_variable(&self, name: &str) -> Option<usize> {
        self.variables.borrow().find(name)
    }

    fn module_variable_count(&self) -> usize {
        self.variables.borrow().slots.len()
    }

    fn define_module_variable(&self, name: &str) -> usize {
        let mut variables = self.variables.borrow_mut();
        if let Some(variable) = variables.find(name) {
            return variable;
        }
        let mut globals = self.globals.borrow_mut();
        variables.add(name, index(globals.len()));
        globals.push(Value::NULL);
        variables.slots.len() - 1
    }

    fn init_module_variables(&self, _: usize) {}

    fn module_name(&self) -> String {
        self.module_name.clone()
    }

    fn max_nesting(&self) -> usize {
        self.max_nesting
    }

    fn records_debug_info(&self) -> bool {
        self.is_debugged
    }
}

impl Vm {
    /// Compile source code for a module, and add it to the program. Returns its
    /// top-level code. That of an expression returns its value.
    pub(crate) fn load(
        &mut self,
        module: usize,
        source: &str,
        is_expression: bool,
    ) -> Result<FunctionId, LoadError> {
        let before = self.program.variables_size(module) + self.symbols.size();
        #[cfg(test)]
        let is_active = self.heap.stress.stop();
        let result = self.compile(module, source, is_expression);
        #[cfg(test)]
        self.heap.stress.restore(is_active);
        let after = self.program.variables_size(module) + self.symbols.size();
        self.heap.resized(before, after);
        if self.symbols.should_sweep() {
            self.heap.collect_soon();
        }
        result
    }

    /// Check that there is enough memory to load source code. If there is not, nothing
    /// was changed. `copy` is how much memory the source itself uses, if that is for a
    /// copy that the script asked for.
    pub(crate) fn check_source(&mut self, source: &str, copy: usize) -> Result<(), Raised> {
        // Names are stored up to seven times while they are new, and the lexer already
        // copies them.
        let mut size = source.len().saturating_mul(7);
        self.heap.check(size.saturating_add(copy))?;
        // The top-level code is a function as well.
        let (mut tokens, mut errors, mut functions) = (0_usize, 0_usize, 1);
        let mut lexer = Lexer::new(source);
        let mut last = TokenType::Line;
        loop {
            let token = lexer.scan_token().token_type;
            match token {
                TokenType::Eof => break,
                TokenType::Error => errors += 1,
                TokenType::Line if last == TokenType::Line => (),
                _ => tokens += 1,
            }
            // A constructor has two functions.
            functions += 2 * usize::from(token == TokenType::LeftBrace);
            last = token;
        }
        if u32::try_from(source.len()).is_err() {
            size = usize::MAX;
        }
        for (count, size_of_one) in [
            (tokens, TOKEN_SIZE),
            (errors, ERROR_SIZE),
            (count_lines(source), size_of::<u32>()),
        ] {
            size = size.saturating_add(count.saturating_mul(size_of_one));
        }
        self.program.free_code(&mut self.heap, &mut self.functions);
        let spare = self.functions.capacity() - self.functions.len() + self.program.num_free;
        if spare < functions {
            reserve_functions(&mut self.heap, &mut self.functions, functions)?;
        }
        size = size.saturating_add(self.program.size_of_growth(tokens));
        self.heap.check_available(size.saturating_add(copy))
    }

    fn compile(
        &mut self,
        module: usize,
        source: &str,
        is_expression: bool,
    ) -> Result<FunctionId, LoadError> {
        let is_debugged = self.is_debugged();
        #[cfg(feature = "debugger")]
        let is_debugged = is_debugged || self.config.debug_info;
        let Self {
            program,
            symbols,
            functions,
            heap,
            config,
            ..
        } = self;
        let Module {
            name,
            variables,
            find_foreign,
            ..
        } = &mut program.modules[module];
        let is_built_in = name.is_none() || find_foreign.is_some();
        let context = Context {
            module_name: name.clone().unwrap_or_else(|| "core".into()),
            symbols: RefCell::new(symbols),
            variables: RefCell::new(variables),
            globals: RefCell::new(&mut program.globals),
            strings: RefCell::default(),
            functions: RefCell::default(),
            max_nesting: if is_built_in {
                usize::MAX
            } else {
                config.max_code_nesting
            },
            is_debugged,
        };
        let unit = if is_expression {
            Compiler::compile_expression(&context, source)
        } else {
            Compiler::compile(&context, source)
        };
        let unit = unit.map_err(LoadError::Compile)?;
        let strings = context.strings.into_inner();
        let pool = context.functions.into_inner();

        #[cfg(feature = "debugger")]
        for class in unit.debug_classes {
            let fields = &mut program.modules[module].fields;
            fields.insert(class.name, class.fields.into());
        }

        let mut line_starts = Vec::with_capacity(count_lines(source));
        line_starts.push(0);
        let newlines = source.bytes().enumerate().filter(|it| it.1 == b'\n');
        line_starts.extend(newlines.map(|(offset, _)| index(offset) + 1));
        let mut loader = Loader {
            program,
            functions,
            heap,
            module,
            strings: &strings,
            string_values: HashMap::new(),
            pool: &pool,
            line_starts,
            is_debugged,
        };
        loader
            .function(&unit.function, Box::default())
            .map_err(|Raised| {
                // Loading can't be repeated.
                self.heap.take_shortage();
                LoadError::OutOfMemory
            })
    }

    /// The module with this name. A new one starts with all built-in variables.
    pub(crate) fn module(&mut self, name: Option<&str>) -> usize {
        if let Some(found) = self.program.find_module(name) {
            return found;
        }
        let Program {
            modules, globals, ..
        } = &mut self.program;
        let mut variables = Variables::default();
        if let Some(core) = modules.first() {
            for (name, &slot) in core.variables.names.iter().zip(&core.variables.slots) {
                variables.add(name, index(globals.len()));
                globals.push(globals[slot as usize]);
            }
        }
        let size = variables.size + size_of::<Module>() + name.map_or(0, str::len);
        self.heap.resized(0, size);
        modules.push(Module {
            name: name.map(String::from),
            variables,
            find_foreign: None,
            #[cfg(feature = "debugger")]
            fields: HashMap::new(),
        });
        modules.len() - 1
    }

    /// Add a function that calls a foreign method. It belongs to the core module, so
    /// that it is not in stack traces.
    pub(crate) fn foreign_function(
        &mut self,
        method: ForeignBody,
        arity: u8,
    ) -> Result<FunctionId, Raised> {
        let number = self.program.add_foreign(&mut self.heap, method);
        let call = Word::new(op::FOREIGN, 0, arity, 0, number);
        self.core_function(call, arity)
    }

    /// Add a function that runs an instruction, and returns the first slot.
    pub(crate) fn core_function(
        &mut self,
        instruction: Word,
        arity: u8,
    ) -> Result<FunctionId, Raised> {
        let code = [instruction, Word::new(op::RETURN, 0, 0, 0, 0)];
        let function = Function {
            constants: index(code.len()),
            arity,
            num_slots: u32::from(arity) + 1,
            ..Function::default()
        };
        self.add_function((&code, &[0; 2]), function)
    }

    fn add_function(
        &mut self,
        code: (&[Word], &[u32]),
        function: Function,
    ) -> Result<FunctionId, Raised> {
        let (heap, program) = (&mut self.heap, &mut self.program);
        add_function(heap, program, &mut self.functions, code, function)
    }

    /// Prepare a function for being a method of a class with this superclass:
    /// inherited fields come before those that the function knows, and calls to
    /// `super` need to know the superclass.
    ///
    /// The class definition may run more than once, with different superclasses.
    /// Every superclass but the first gets a copy of the function.
    pub(crate) fn bind(
        &mut self,
        function: FunctionId,
        superclass: Id<Class>,
    ) -> Result<FunctionId, Raised> {
        let id = function.0 as usize;
        match self.functions[id].superclass {
            None => {
                self.patch(function, superclass)?;
                return Ok(function);
            }
            Some(bound) if bound == superclass => return Ok(function),
            Some(_) => {}
        }
        self.spend_work(self.functions[id].copies.len() * 8);
        for &copy in &self.functions[id].copies {
            if self.functions[copy.0 as usize].superclass == Some(superclass) {
                return Ok(copy);
            }
        }

        let original = &self.functions[id];
        let range = original.start as usize..original.end as usize;
        // For copying, and then changing it.
        self.spend_work(range.len() * 32);
        // This copy, and then the code of the program with another one.
        let size = range.len() * (size_of::<Word>() + size_of::<u32>());
        let growth = self.program.size_of_growth(range.len());
        self.heap.check_available(size + growth)?;
        let mut code = self.heap.with_capacity(range.len())?;
        code.extend_from_slice(&self.program.code[range.clone()]);
        let mut lines = self.heap.with_capacity(range.len())?;
        lines.extend_from_slice(&self.program.lines[range]);
        let copy = Function {
            constants: original.constants - original.start,
            arity: original.arity,
            num_slots: original.num_slots,
            captures: original.captures.clone(),
            module: original.module,
            name: original.name.clone(),
            closures: original.closures.clone(),
            uses_super: original.uses_super,
            first_field: original.first_field,
            #[cfg(feature = "debugger")]
            names: original.names.clone(),
            ..Function::default()
        };
        let copy = self.add_function((&code, &lines), copy)?;
        self.patch(copy, superclass)?;
        let original = &mut self.functions[id];
        let before = original.extra();
        original.copies.push(copy);
        let after = original.extra();
        self.heap.resized(before, after);
        Ok(copy)
    }

    fn patch(&mut self, function: FunctionId, superclass: Id<Class>) -> Result<(), Raised> {
        let first_field = self.heap.class(superclass).num_fields;
        let id = function.0 as usize;
        // First what can fail, so that it can be repeated.
        for number in 0..self.functions[id].closures.len() {
            let function = &self.functions[id];
            let ip = (function.start + function.closures[number]) as usize;
            let word = self.program.code[ip];
            // Methods of a class inside of this function have another superclass.
            if word.op() == op::CLOSURE {
                let closure = self.bind(FunctionId(word.d()), superclass)?;
                self.program.code[ip] = word.with_d(closure.0);
            }
        }
        let function = &mut self.functions[id];
        function.superclass = Some(superclass);
        let before = core::mem::replace(&mut function.first_field, first_field);
        if function.uses_super {
            self.program.code[function.constants as usize] =
                Word(Value::from(superclass).to_bits());
        }
        let code = &mut self.program.code[function.start as usize..function.constants as usize];
        let mut ip = 0;
        while let Some(word) = code.get_mut(ip) {
            if matches!(word.op(), op::FIELD | op::SET_FIELD) {
                *word = word.with_c(word.c() - before + first_field);
            }
            ip += word.size();
        }
        Ok(())
    }
}

/// Adds the functions of one source file to the program.
struct Loader<'a> {
    program: &'a mut Program,
    functions: &'a mut Vec<Function>,
    heap: &'a mut Heap,
    module: usize,
    strings: &'a StringPool,
    string_values: HashMap<u32, Value>,
    pool: &'a FunctionPool,
    /// Offset of the start of each line.
    line_starts: Vec<u32>,
    is_debugged: bool,
}

impl Loader<'_> {
    fn function(
        &mut self,
        function: &ObjFunction,
        captures: Box<[Capture]>,
    ) -> Result<FunctionId, Raised> {
        let translated = Translator::new(self, function).run()?;
        let function = Function {
            constants: translated.constants,
            arity: function.arity as u8,
            num_slots: translated.num_slots,
            captures,
            module: self.module,
            name: function.name.clone(),
            closures: translated.closures,
            uses_super: translated.uses_super,
            #[cfg(feature = "debugger")]
            names: translated.names,
            ..Function::default()
        };
        let code = (&translated.code[..], &translated.lines[..]);
        add_function(self.heap, self.program, self.functions, code, function)
    }

    fn string(&mut self, id: compiler::StringId) -> Value {
        *self
            .string_values
            .entry(id.index())
            .or_insert_with(|| self.heap.string(self.strings.get(id)))
    }

    /// The 1-based line of an offset, or 0 if it is not from the source.
    fn line(&self, offset: usize) -> u32 {
        if offset == usize::MAX {
            return 0;
        }
        let is_before = |&start: &u32| start as usize <= offset;
        self.line_starts.partition_point(is_before) as u32
    }
}

/// Where a value on the compiler's stack is while the code runs.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Slot {
    /// In the stack slot itself.
    Here,
    /// The same as in this lower slot, whose value is there itself.
    Copy(usize),
    Constant(Value),
}

/// The code of a function, in which all positions are relative to its start.
struct Translated {
    code: Vec<Word>,
    lines: Vec<u32>,
    constants: u32,
    closures: Box<[u32]>,
    uses_super: bool,
    num_slots: u32,
    #[cfg(feature = "debugger")]
    names: Option<Box<Names>>,
}

/// Translates one function.
struct Translator<'a, 'b> {
    loader: &'a mut Loader<'b>,
    function: &'a ObjFunction,
    code: Vec<Word>,
    lines: Vec<u32>,
    /// The compiler's stack before the current instruction.
    stack: Vec<Slot>,
    /// Closures can change these slots at any time.
    captured: [bool; WINDOW],
    /// How many slots can be addressed.
    window: usize,
    num_slots: usize,
    /// The line of the current instruction.
    line: u32,
    /// The instructions that others jump to.
    is_target: Vec<bool>,
    /// The size of the stack at the targets of the jumps so far.
    arrivals: Vec<Option<usize>>,
    /// The jumps, and which instructions they go to.
    jumps: Vec<(usize, usize)>,
    /// Where the code last had an instruction that counts for the budget.
    counted: usize,
    constants: Vec<Value>,
    /// Finds equal constants.
    constant_indices: HashMap<u64, u32>,
    /// The words that refer to a constant, by its index for now.
    constant_words: Vec<usize>,
    closures: Vec<u32>,
    uses_super: bool,
    /// Whether there is not enough memory for a function in this one.
    has_failed: bool,
}

impl<'a, 'b> Translator<'a, 'b> {
    fn new(loader: &'a mut Loader<'b>, function: &'a ObjFunction) -> Self {
        let count = function.instructions.len();
        let mut num_slots = function.max_slots as usize + function.arity;
        let mut window = WINDOW;
        if num_slots > WINDOW {
            window = SCRATCH;
            num_slots += WINDOW - SCRATCH + MAX_CALL_SLOTS;
        }
        Self {
            loader,
            function,
            code: Vec::with_capacity(count),
            lines: Vec::with_capacity(count),
            stack: vec![Slot::Here; function.arity + 1],
            captured: [false; WINDOW],
            window,
            num_slots,
            line: 0,
            is_target: vec![false; count + 1],
            arrivals: vec![None; count + 1],
            jumps: Vec::new(),
            counted: 0,
            constants: Vec::new(),
            constant_indices: HashMap::new(),
            constant_words: Vec::new(),
            closures: Vec::new(),
            uses_super: false,
            has_failed: false,
        }
    }

    fn run(mut self) -> Result<Translated, Raised> {
        let function = self.function;
        let instructions = &function.instructions[..];
        let is_super = |it: &Instruction| matches!(it, Instruction::Super(..));
        if instructions.iter().any(is_super) {
            self.uses_super = true;
            self.constants.push(Value::NULL);
        }
        for (at, &instruction) in instructions.iter().enumerate() {
            if let Some(target) = jump_target(at, instruction) {
                self.is_target[target] = true;
            }
            let captures = self.closure_function(instruction).map(captured_locals);
            for slot in captures.into_iter().flatten() {
                self.captured[slot] = true;
            }
        }

        if self.window < WINDOW {
            self.emit(op::RESERVE, 0, 0, 0, self.num_slots as u32);
        }
        let mut positions = Vec::with_capacity(instructions.len());
        let mut reachable = true;
        let mut at = 0;
        while at < instructions.len() {
            if self.is_target[at] {
                // Other paths lead here, and they have to agree on where things are.
                if reachable {
                    self.place_all();
                }
                if let Some(size) = self.arrivals[at] {
                    debug_assert!(!reachable || self.stack.len() == size);
                    self.stack.clear();
                    self.stack.resize(size, Slot::Here);
                    reachable = true;
                }
            }
            positions.push(self.code.len());
            let mut count = 1;
            if reachable {
                self.line = self.loader.line(function.source_spans[at].start);
                self.count_long_code(instructions[at]);
                count = self.instruction(at);
                if self.loader.is_debugged {
                    // The debugger finds each variable in its own slot, without tables
                    // that say where else its value is at which instruction.
                    self.place_all();
                }
                reachable = !matches!(
                    instructions[at],
                    Instruction::Jump(_) | Instruction::Loop(_) | Instruction::Return
                );
            }
            at += count;
            // Nothing jumps to instructions that were translated together.
            positions.resize(at, self.code.len());
        }

        #[cfg(feature = "debugger")]
        let names = self
            .loader
            .is_debugged
            .then(|| Box::new(self.names(&positions)));
        for (jump, target) in self.jumps {
            let distance = positions[target] as i32 - (jump as i32 + 1);
            self.code[jump] = self.code[jump].with_d(distance as u32);
        }
        if self.has_failed {
            return Err(Raised);
        }
        let constants = index(self.code.len());
        for at in self.constant_words {
            let word = self.code[at];
            self.code[at] = word.with_d(constants + word.d() - index(at + 1));
        }
        let words = self.constants.iter().map(|value| Word(value.to_bits()));
        self.code.extend(words);
        self.lines.resize(self.code.len(), 0);
        Ok(Translated {
            code: self.code,
            lines: self.lines,
            constants,
            closures: self.closures.into(),
            uses_super: self.uses_super,
            num_slots: self.num_slots as u32,
            #[cfg(feature = "debugger")]
            names,
        })
    }

    /// Code without loops and calls is not free either if there is much of it. So this
    /// adds a loop with nothing in it now and then. Debuggers would stop at those.
    fn count_long_code(&mut self, next: Instruction) {
        let is_long = self.code.len() - self.counted >= MAX_UNCOUNTED;
        // Nothing may come between a comparison and the jump that uses it.
        let is_possible = !self.loader.is_debugged && !matches!(next, Instruction::JumpIf(_));
        if cfg!(feature = "budget") && is_long && is_possible {
            self.emit(op::LOOP, 0, 0, 0, 0);
            self.counted = self.code.len();
        }
    }

    /// `positions` is where each instruction is in the code.
    #[cfg(feature = "debugger")]
    fn names(&self, positions: &[usize]) -> Names {
        let position = |at: u32| {
            let position = positions.get(at as usize).copied();
            index(position.unwrap_or(self.code.len()))
        };
        // The compiler's own variables have names that scripts can't use.
        let locals = self.function.debug_locals.iter();
        let locals = locals.filter(|local| !local.name.ends_with(' '));
        let locals = locals.map(|local| LocalName {
            name: local.name.clone(),
            slot: self.position(local.slot.into()),
            scope: position(local.start)..position(local.end),
        });
        Names {
            locals: locals.collect(),
            upvalues: self.function.debug_upvalues.clone(),
        }
    }

    /// Emit an instruction, or its second word, whose last operand is a constant.
    fn emit_with_constant(&mut self, op: u8, a: u8, [b, c]: [u8; 2], value: Value) {
        let next = index(self.constants.len());
        let constant = *self.constant_indices.entry(value.to_bits()).or_insert(next);
        if constant == next {
            self.constants.push(value);
        }
        self.constant_words.push(self.code.len());
        self.emit(op, a, b, c, constant);
    }

    fn closure_function(&self, instruction: Instruction) -> Option<&'b ObjFunction> {
        let Instruction::Closure(constant) = instruction else {
            return None;
        };
        match self.function.constants[usize::from(constant)] {
            compiler::Value::Function(id) => Some(self.loader.pool.get(id)),
            _ => None,
        }
    }

    fn constant(&mut self, constant: u16) -> Value {
        match self.function.constants[usize::from(constant)] {
            compiler::Value::Number(number) => Value::number(number),
            compiler::Value::String(id) => self.loader.string(id),
            compiler::Value::True => Value::TRUE,
            compiler::Value::False => Value::FALSE,
            _ => Value::NULL,
        }
    }

    fn emit(&mut self, op: u8, a: u8, b: u8, c: u8, d: u32) {
        self.code.push(Word::new(op, a, b, c, d));
        self.lines.push(self.line);
    }

    // ── Slots ──────────────────────────────────────────────────────────

    /// Where a slot is in the frame.
    fn position(&self, slot: usize) -> u32 {
        let gap = if slot < self.window {
            0
        } else {
            WINDOW - self.window
        };
        (slot + gap) as u32
    }

    /// The slot to read a value from. `scratch` is different for each value that
    /// an instruction reads.
    fn read(&mut self, slot: usize, scratch: usize) -> u8 {
        match self.stack[slot] {
            Slot::Here => self.load(slot, scratch),
            Slot::Copy(original) => self.load(original, scratch),
            Slot::Constant(value) if slot >= self.window => {
                let scratch = (SCRATCH + scratch) as u8;
                self.emit_with_constant(op::CONSTANT, scratch, [0; 2], value);
                scratch
            }
            Slot::Constant(_) => {
                self.place(slot);
                slot as u8
            }
        }
    }

    fn load(&mut self, slot: usize, scratch: usize) -> u8 {
        if slot < self.window {
            return slot as u8;
        }
        let scratch = (SCRATCH + scratch) as u8;
        self.emit(op::LOAD_FAR, scratch, 0, 0, self.position(slot));
        scratch
    }

    /// The slot in which an instruction has to put a value for `slot`. Then call
    /// [`Self::written`].
    fn write(&self, slot: usize) -> u8 {
        if slot < self.window {
            slot as u8
        } else {
            SCRATCH as u8
        }
    }

    fn written(&mut self, slot: usize) {
        if slot >= self.window {
            self.emit(op::STORE_FAR, SCRATCH as u8, 0, 0, self.position(slot));
        }
        self.stack[slot] = Slot::Here;
    }

    /// Make sure that a value is in its slot.
    fn place(&mut self, slot: usize) {
        self.assign(slot, slot);
    }

    /// Copy the value of `from` to slot `to`.
    fn assign(&mut self, to: usize, from: usize) {
        let original = match self.stack[from] {
            Slot::Here => from,
            Slot::Copy(original) => original,
            Slot::Constant(value) => {
                self.emit_with_constant(op::CONSTANT, self.write(to), [0; 2], value);
                self.written(to);
                return;
            }
        };
        if original != to {
            let value = self.load(original, 0);
            if to < self.window {
                self.emit(op::MOVE, to as u8, value, 0, 0);
            } else {
                self.emit(op::STORE_FAR, value, 0, 0, self.position(to));
            }
        }
        self.stack[to] = Slot::Here;
    }

    fn place_below(&mut self, size: usize) {
        for slot in 0..size {
            self.place(slot);
        }
    }

    fn place_all(&mut self) {
        self.place_below(self.stack.len());
    }

    /// Place the values that are the same as slot `original`, which is about to
    /// change. Returns whether there were any.
    fn place_copies(&mut self, original: usize) -> bool {
        let mut any = false;
        for slot in original + 1..self.stack.len() {
            if self.stack[slot] == Slot::Copy(original) {
                self.place(slot);
                any = true;
            }
        }
        any
    }

    /// The slot of the last value.
    fn top(&self) -> usize {
        self.stack.len() - 1
    }

    fn pop(&mut self, count: usize) {
        self.stack.truncate(self.stack.len() - count);
    }

    /// Push the result of an instruction.
    fn push(&mut self, op: u8, b: u8, c: u8, d: u32) {
        let slot = self.stack.len();
        self.emit(op, self.write(slot), b, c, d);
        self.stack.push(Slot::Here);
        self.written(slot);
    }

    // ── Instructions ───────────────────────────────────────────────────

    /// Translate the instruction, and maybe some after it. Returns how many.
    fn instruction(&mut self, at: usize) -> usize {
        let instruction = self.function.instructions[at];
        match instruction {
            Instruction::LoadLocal(slot) => {
                let slot = usize::from(slot);
                self.stack.push(match self.stack[slot] {
                    Slot::Here => Slot::Copy(slot),
                    delayed => delayed,
                });
                if self.captured[slot] {
                    self.place(self.top());
                }
            }
            Instruction::StoreLocal(slot) => self.store_local(at, usize::from(slot)),
            Instruction::LoadUpvalue(upvalue) => self.push(op::UPVALUE, upvalue, 0, 0),
            Instruction::StoreUpvalue(upvalue) => {
                let value = self.read(self.top(), 0);
                self.emit(op::SET_UPVALUE, value, upvalue, 0, 0);
            }
            Instruction::LoadModuleVar(variable) => {
                let global = self.global(variable);
                self.push(op::GLOBAL, 0, 0, global);
            }
            Instruction::StoreModuleVar(variable) => {
                let global = self.global(variable);
                let value = self.read(self.top(), 0);
                self.emit(op::SET_GLOBAL, value, 0, 0, global);
            }
            Instruction::LoadFieldThis(field) => self.push(op::FIELD, 0, field, 0),
            Instruction::LoadField(field) => {
                let instance = self.read(self.top(), 0);
                self.pop(1);
                self.push(op::FIELD, instance, field, 0);
            }
            Instruction::StoreFieldThis(field) => {
                let value = self.read(self.top(), 0);
                self.emit(op::SET_FIELD, 0, value, field, 0);
            }
            Instruction::StoreField(field) => {
                let instance = self.read(self.top(), 0);
                let value = self.read(self.top() - 1, 1);
                self.emit(op::SET_FIELD, instance, value, field, 0);
                self.pop(1);
            }

            Instruction::Constant(constant) => {
                let value = self.constant(constant);
                self.stack.push(Slot::Constant(value));
            }
            Instruction::Null => self.stack.push(Slot::Constant(Value::NULL)),
            Instruction::EndModule => {
                self.emit(op::END_MODULE, 0, 0, 0, index(self.loader.module));
                self.stack.push(Slot::Constant(Value::NULL));
            }
            Instruction::False => self.stack.push(Slot::Constant(Value::FALSE)),
            Instruction::True => self.stack.push(Slot::Constant(Value::TRUE)),
            Instruction::Pop => self.pop(1),

            Instruction::Call(args, symbol) => return self.call(at, args, symbol),
            Instruction::Super(args, symbol, _) => self.plain_call(args, symbol, true),

            Instruction::Jump(_) => self.jump(at, op::JUMP, 0),
            Instruction::Loop(_) => self.jump(at, op::LOOP, 0),
            Instruction::JumpIf(_) => self.jump_if_false(at),
            Instruction::And(_) | Instruction::Or(_) => {
                self.place_all();
                let condition = self.read(self.top(), 0);
                let op = match instruction {
                    Instruction::And(_) => op::JUMP_IF_FALSE,
                    _ => op::JUMP_IF_TRUE,
                };
                self.jump(at, op, condition);
                self.pop(1);
            }
            Instruction::Return => {
                let value = self.read(self.top(), 0);
                self.emit(op::RETURN, value, 0, 0, 0);
            }

            Instruction::Closure(_) => self.closure(at),
            Instruction::CloseUpvalue => {
                let slot = self.top();
                self.place(slot);
                self.emit(op::CLOSE_UPVALUES, 0, 0, 0, self.position(slot));
                self.pop(1);
            }

            Instruction::Class(fields) => self.class(fields, false),
            Instruction::ForeignClass => self.class(0, true),
            Instruction::MethodInstance(symbol) | Instruction::MethodStatic(symbol) => {
                let is_static = matches!(instruction, Instruction::MethodStatic(_));
                let pair = self.place_pair();
                self.emit(op::METHOD, pair, is_static.into(), 0, symbol.into());
                self.pop(2);
            }
            Instruction::SetClassAttributes => {
                let pair = self.place_pair();
                self.emit(op::ATTRIBUTES, pair, 0, 0, 0);
                self.pop(2);
            }
            Instruction::Construct => self.emit(op::CONSTRUCT, 0, 0, 0, 0),
            Instruction::ForeignConstruct => {
                let args = self.function.arity as u8;
                self.emit(op::CONSTRUCT_FOREIGN, 0, args, 0, 0);
            }
            Instruction::ImportModule(constant) => {
                let name = self.constant(constant);
                self.stack.push(Slot::Constant(name));
                let slot = self.top();
                self.place(slot);
                self.emit(op::IMPORT, 0, 0, 0, self.position(slot));
            }
            Instruction::ImportVariable(constant) => {
                let name = self.constant(constant);
                let slot = self.stack.len();
                self.emit_with_constant(op::IMPORT_VARIABLE, self.write(slot), [0; 2], name);
                self.stack.push(Slot::Here);
                self.written(slot);
            }
        }
        1
    }

    fn class(&mut self, fields: u8, is_foreign: bool) {
        let pair = self.place_pair();
        self.emit(op::CLASS, pair, fields, is_foreign.into(), 0);
        self.pop(1);
        let slot = self.top();
        if slot < self.window && usize::from(pair) != slot {
            self.emit(op::MOVE, slot as u8, pair, 0, 0);
        }
        self.written(slot);
    }

    fn global(&self, variable: u16) -> u32 {
        let module = &self.loader.program.modules[self.loader.module];
        module.variables.slots[usize::from(variable)]
    }

    fn closure(&mut self, at: usize) {
        let instructions = &self.function.instructions;
        let Some(function) = self.closure_function(instructions[at]) else {
            unreachable!("the constant is a function");
        };
        for slot in captured_locals(function) {
            self.place(slot);
        }
        let op = match instructions.get(at + 2) {
            Some(Instruction::MethodInstance(_) | Instruction::MethodStatic(_)) => {
                op::METHOD_CLOSURE
            }
            _ => op::CLOSURE,
        };
        let captures = function.upvalue_captures.iter();
        let captures = captures.map(|capture| match *capture {
            UpvalueCapture::Local(slot) => Capture::Local(self.position(slot.into())),
            UpvalueCapture::Upvalue(upvalue) => Capture::Upvalue(upvalue),
        });
        let captures = captures.collect();
        let function = self.loader.function(function, captures);
        self.has_failed |= function.is_err();
        self.closures.push(index(self.code.len()));
        self.push(op, 0, 0, function.unwrap_or_default().0);
    }

    /// Make sure that the top two values are next to each other. Returns the first
    /// one's slot.
    fn place_pair(&mut self) -> u8 {
        let slot = self.top() - 1;
        if slot + 1 < self.window {
            self.place(slot);
            self.place(slot + 1);
            return slot as u8;
        }
        for offset in 0..2 {
            let value = self.read(slot + offset, offset);
            let target = (SCRATCH + offset) as u8;
            if value != target {
                self.emit(op::MOVE, target, value, 0, 0);
            }
        }
        SCRATCH as u8
    }

    fn store_local(&mut self, at: usize, slot: usize) {
        let top = self.top();
        if self.stack[top] == Slot::Copy(slot) {
            return;
        }
        let any_copies = self.place_copies(slot);
        // If nothing else uses the value, it doesn't have to be on the stack.
        let is_dropped = !self.is_target[at]
            && !self.is_target[at + 1]
            && self.function.instructions[at + 1] == Instruction::Pop;
        if is_dropped && !any_copies && slot < self.window && self.redirect(top, slot) {
            self.stack[slot] = Slot::Here;
            return;
        }
        self.assign(slot, top);
    }

    /// Let the last instruction write its result to `slot` instead of `top`.
    /// Returns false if it can't.
    fn redirect(&mut self, top: usize, slot: usize) -> bool {
        if self.stack[top] != Slot::Here || top >= self.window {
            return false;
        }
        let Some(last) = self.code.last_mut() else {
            return false;
        };
        let (top, slot) = (top as u8, slot as u8);
        if last.a() != top {
            return false;
        }
        match last.op() {
            op::GLOBAL | op::UPVALUE | op::FIELD => *last = last.with_a(slot),
            op::ADD | op::SUBTRACT | op::MULTIPLY | op::DIVIDE => {
                *last = last.with_d(slot.into());
                self.emit(op::MOVE, slot, top, 0, 0);
            }
            op::ADD_NUMBER | op::SUBTRACT_NUMBER | op::MULTIPLY_NUMBER | op::DIVIDE_NUMBER => {
                *last = last.with_c(slot);
                self.emit(op::MOVE, slot, top, 0, 0);
            }
            _ => return false,
        }
        true
    }

    // ── Jumps ──────────────────────────────────────────────────────────

    /// Jump to where the instruction does. The stack is what it is there.
    fn jump(&mut self, at: usize, op: u8, condition: u8) {
        self.place_all();
        let target = jump_target(at, self.function.instructions[at]).expect("it is a jump");
        self.arrivals[target] = Some(self.stack.len());
        self.jumps.push((self.code.len(), target));
        self.emit(op, condition, 0, 0, 0);
    }

    fn jump_if_false(&mut self, at: usize) {
        let top = self.top();
        if matches!(self.stack[top], Slot::Constant(value) if !value.is_falsy()) {
            self.pop(1);
            return;
        }
        self.place_below(top);
        let condition = self.read(top, 0);
        self.pop(1);
        self.jump(at, op::JUMP_IF_FALSE, condition);
    }

    // ── Calls ──────────────────────────────────────────────────────────

    fn call(&mut self, at: usize, args: u8, symbol: u16) -> usize {
        let base = self.top() - usize::from(args);
        // An operator needs its slots for the case that it calls the method.
        let operator = OPERATORS.get(usize::from(symbol)).copied();
        let operator = operator.filter(|_| base + usize::from(args) < self.window);

        let a = base as u8;
        match operator {
            Some("+(_)") => self.arithmetic(op::ADD, base),
            Some("-(_)") => self.arithmetic(op::SUBTRACT, base),
            Some("*(_)") => self.arithmetic(op::MULTIPLY, base),
            Some("/(_)") => self.arithmetic(op::DIVIDE, base),
            Some("<(_)") => self.comparison(at, op::LESS, base),
            Some(">(_)") => self.comparison(at, op::GREATER, base),
            Some("<=(_)") => self.comparison(at, op::LESS_EQUAL, base),
            Some(">=(_)") => self.comparison(at, op::GREATER_EQUAL, base),
            Some("==(_)") => self.comparison(at, op::EQUAL, base),
            Some("!=(_)") => self.comparison(at, op::NOT_EQUAL, base),
            Some("%(_)") => self.binary(op::REMAINDER, base),
            Some("[_]") => self.binary(op::SUBSCRIPT, base),
            Some("iteratorValue(_)") => self.binary(op::ITERATOR_VALUE, base),
            Some("!") => {
                let value = self.read(base, 0);
                self.emit(op::NOT, a, value, 0, 0);
            }
            Some("-") => {
                let value = self.read(base, 0);
                self.emit(op::NEGATE, a, value, 0, 0);
            }
            Some("[_]=(_)") => {
                let list = self.read(base, 0);
                let index = self.read(base + 1, 1);
                let value = self.read(base + 2, 2);
                self.emit(op::SET_SUBSCRIPT, a, list, index, value.into());
            }
            Some("iterate(_)") => {
                if let Some(iterator) = self.loop_iterator(at, base + 1) {
                    // Nothing may come between the three instructions.
                    self.place_below(base);
                    let sequence = self.read(base, 0);
                    self.emit(op::ITERATE, a, sequence, iterator, 0);
                    self.pop(1);
                    self.stack[base] = Slot::Here;
                    self.store_local(at + 1, iterator.into());
                    self.jump_if_false(at + 2);
                    return 3;
                }
                self.plain_call(args, symbol, false);
            }
            _ => self.plain_call(args, symbol, false),
        }
        self.stack.truncate(base);
        self.stack.push(Slot::Here);
        1
    }

    fn binary(&mut self, op: u8, base: usize) {
        let left = self.read(base, 0);
        let right = self.read(base + 1, 1);
        self.emit(op, base as u8, left, right, 0);
    }

    fn arithmetic(&mut self, op: u8, base: usize) {
        let a = base as u8;
        let left = self.read(base, 0);
        if let Some(number) = self.number(base + 1) {
            self.emit(op - op::ADD + op::ADD_NUMBER, a, left, a, number);
        } else {
            let right = self.read(base + 1, 1);
            self.emit(op, a, left, right, base as u32);
        }
    }

    fn comparison(&mut self, at: usize, op: u8, base: usize) {
        let mut op = op;
        let next = self.function.instructions.get(at + 1);
        if matches!(next, Some(Instruction::JumpIf(_))) {
            // Nothing may come between this and the jump.
            self.place_below(base);
            op = op - op::LESS + op::JUMP_LESS;
        }
        let left = self.read(base, 0);
        if let Some(number) = self.number(base + 1) {
            self.emit(op - op::LESS + op::LESS_NUMBER, base as u8, left, 0, number);
        } else {
            let right = self.read(base + 1, 1);
            self.emit(op, base as u8, left, right, 0);
        }
    }

    /// The value as an operand, if it is known to be a number that fits.
    fn number(&self, slot: usize) -> Option<u32> {
        match self.stack[slot] {
            Slot::Constant(value) => immediate(value.as_number()?),
            _ => None,
        }
    }

    /// If a call of `iterate` is the condition of a loop that stores the result in
    /// its argument, the slot of that variable.
    fn loop_iterator(&self, at: usize, argument: usize) -> Option<u8> {
        let rest = self.function.instructions.get(at + 1..at + 3)?;
        let &[Instruction::StoreLocal(variable), Instruction::JumpIf(_)] = rest else {
            return None;
        };
        let is_loop = self.stack[argument] == Slot::Copy(variable.into())
            && usize::from(variable) < self.window
            && !self.is_target[at + 1]
            && !self.is_target[at + 2];
        is_loop.then_some(variable)
    }

    fn plain_call(&mut self, args: u8, symbol: u16, is_super: bool) {
        let base = self.top() - usize::from(args);
        for slot in base..=self.top() {
            self.place(slot);
        }
        let mut position = self.position(base);
        let is_split = base < self.window && self.top() >= self.window;
        if is_split {
            // The receiver and the arguments have to be next to each other.
            position = self.position(self.top() + 1);
            for (slot, position) in (base..=self.top()).zip(position..) {
                let value = self.load(slot, 0);
                self.emit(op::STORE_FAR, value, 0, 0, position);
            }
        }
        let symbol = u32::from(symbol);
        let mut superclass = NO_CONSTANT;
        if is_super {
            // The first constant, which the second word refers to.
            superclass = 0;
            self.constant_words.push(self.code.len() + 1);
        }
        if self.top() >= self.window {
            self.emit(op::CALL_FAR, 0, args, 0, position);
            let [low, high, ..] = symbol.to_le_bytes();
            self.emit(op::CALL_FAR, 0, low, high, superclass);
            if is_split {
                self.emit(op::LOAD_FAR, base as u8, 0, 0, position);
            }
        } else if is_super {
            self.emit(op::SUPER, base as u8, args, 0, symbol);
            self.emit(op::SUPER, 0, 0, 0, superclass);
        } else {
            self.emit(op::CALL, base as u8, args, 0, symbol);
        }
        self.stack.truncate(base);
        self.stack.push(Slot::Here);
    }
}

fn captured_locals(function: &ObjFunction) -> impl Iterator<Item = usize> + '_ {
    function
        .upvalue_captures
        .iter()
        .filter_map(|capture| match *capture {
            UpvalueCapture::Local(slot) => Some(slot.into()),
            UpvalueCapture::Upvalue(_) => None,
        })
}

fn jump_target(at: usize, instruction: Instruction) -> Option<usize> {
    match instruction {
        Instruction::Jump(distance)
        | Instruction::JumpIf(distance)
        | Instruction::And(distance)
        | Instruction::Or(distance) => Some(at + 1 + usize::from(distance)),
        Instruction::Loop(distance) => Some(at + 1 - usize::from(distance)),
        _ => None,
    }
}
