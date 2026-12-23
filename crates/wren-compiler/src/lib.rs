//! Compiles Wren source code to bytecode.
//!
//! The source is parsed to an AST by `wren-syntax`, which is then walked to emit
//! [`Instruction`]s. What the compiler shares with the VM that will run them goes
//! through [`CompilationContext`].

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod code;
mod codegen_ast;
mod codegen_class;
mod codegen_expr;
mod context;
mod emit;
mod error;
mod function;
mod instruction;
mod pools;
mod types;
mod value;

pub use context::CompilationContext;
pub use error::CompileError;
pub use function::{ObjFunction, UpvalueCapture};
pub use instruction::Instruction;
pub use pools::{FunctionPool, StringPool};
pub use types::{DebugClass, DebugLocal};
pub use value::{FunctionId, StringId, Value};

#[cfg(test)]
mod tests;

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use wren_syntax::ast::{Diagnostic, Severity};
use wren_syntax::parser::{parse, parse_expression};
use wren_syntax::span::Span;

use code::Code;
use types::*;

/// What a successful [`Compiler::compile`] yields.
#[derive(Debug)]
pub struct CompiledUnit {
    /// The top-level code of the module.
    pub function: ObjFunction,
    /// Debug info of the module's classes (empty unless compiled under an
    /// attached debugger).
    pub debug_classes: Vec<DebugClass>,
}

/// Parser and compiler
///
/// The compiler uses a stack-based approach for nested scopes (method bodies,
/// function literals). Instead of raw `*mut Compiler` parent pointers, the
/// current compiler's state is saved onto the `ancestors` stack when entering
/// a child scope, and restored when leaving. This makes parent-chain access
/// fully safe through index-based Vec access.
pub struct Compiler<'src> {
    /// Compilation context (trait object — backed by CBackendContext)
    pub(crate) vm: &'src dyn CompilationContext,

    /// Source text being compiled (for span → line conversion)
    pub(crate) source: &'src str,

    /// Saved parent compiler states (index 0 = outermost/root).
    /// When entering a child scope, the current state is pushed here.
    /// When leaving, it is popped and restored.
    pub(crate) ancestors: Vec<CompilerState<'src>>,

    /// Current source span for instructions emitted by shared helpers
    pub(crate) current_span: Span,

    /// Collected diagnostics (parse + codegen errors/warnings)
    pub(crate) diagnostics: Vec<Diagnostic>,

    /// Has error occurred
    pub(crate) had_error: bool,

    /// First error location (for reporting)
    pub(crate) first_error_line: usize,

    /// Code of the current function
    pub(crate) code: Code,

    /// Local variables
    pub(crate) locals: Vec<Local>,

    /// Current scope depth (-1 = module level, >= 0 = local scopes)
    pub(crate) scope_depth: i32,

    /// Upvalues captured from enclosing functions
    pub(crate) upvalues: [CompilerUpvalue; MAX_UPVALUES],

    /// Number of upvalues captured
    pub(crate) num_upvalues: usize,

    /// Current class being compiled (if any)
    pub(crate) enclosing_class: Option<Rc<RefCell<ClassInfo>>>,

    /// Current loop being compiled (if any)
    pub(crate) current_loop: Option<Box<Loop>>,

    /// Module-level variables (only in root compiler)
    pub(crate) module_variables: Vec<ModuleVariable>,

    /// Module-wide debug info for classes (accumulated across all classes, not swapped on push/pop).
    pub(crate) debug_classes: Vec<DebugClass>,

    /// True if compiling inside a function/block body (where slot 0 holds closure/receiver)
    pub(crate) in_function: bool,

    /// Number of attributes seen (including compile-time only ones)
    pub(crate) num_attributes: usize,

    /// Attributes for the next class or method
    pub(crate) attributes: Option<AttributeMap>,
}

impl<'src> Compiler<'src> {
    /// Create a new root compiler
    pub(crate) fn new(vm: &'src dyn CompilationContext, source: &'src str) -> Self {
        // Reserve slot 0 for closure/receiver (like C Wren).
        let reserved_local = Local {
            name: String::new(),
            depth: -1,
            is_upvalue: false,
        };

        Self {
            vm,
            source,
            ancestors: Vec::new(),
            current_span: Span::point(0),
            diagnostics: Vec::new(),
            had_error: false,
            first_error_line: 0,
            code: Code::default(),
            locals: vec![reserved_local],
            scope_depth: -1,
            upvalues: [CompilerUpvalue {
                is_local: false,
                index: 0,
            }; MAX_UPVALUES],
            num_upvalues: 0,
            enclosing_class: None,
            current_loop: None,
            module_variables: Vec::new(),
            debug_classes: Vec::new(),
            in_function: false,
            num_attributes: 0,
            attributes: None,
        }
    }

    /// Enter a child scope (method body, function literal).
    ///
    /// Saves the current compiler state onto the `ancestors` stack and resets
    /// the active fields for the child scope. After compilation of the child
    /// is done, call `pop_scope()` to restore the parent state and retrieve
    /// the child's compiled output.
    pub(crate) fn push_scope(&mut self) {
        log::debug!(
            "push_scope: saving parent state, in_function={}",
            self.in_function
        );

        let parent_state = CompilerState {
            code: core::mem::take(&mut self.code),
            locals: core::mem::take(&mut self.locals),
            scope_depth: self.scope_depth,
            upvalues: self.upvalues,
            num_upvalues: self.num_upvalues,
            enclosing_class: self.enclosing_class.take(),
            current_loop: self.current_loop.take(),
            diagnostics: core::mem::take(&mut self.diagnostics),
            had_error: self.had_error,
            first_error_line: self.first_error_line,
            in_function: self.in_function,
            num_attributes: self.num_attributes,
            attributes: self.attributes.take(),
            _phantom: core::marker::PhantomData,
        };
        self.ancestors.push(parent_state);

        // Reset to child state
        let reserved_local = Local {
            name: String::new(),
            depth: -1,
            is_upvalue: false,
        };
        self.locals = vec![reserved_local];
        self.scope_depth = -1;
        self.upvalues = [CompilerUpvalue {
            is_local: false,
            index: 0,
        }; MAX_UPVALUES];
        self.num_upvalues = 0;
        self.enclosing_class = None;
        self.current_loop = None;
        self.diagnostics = Vec::new();
        self.had_error = false;
        self.first_error_line = 0;
        self.in_function = true;
        self.num_attributes = 0;
        self.attributes = None;
    }

    /// Leave a child scope.
    ///
    /// Restores the parent compiler state from the `ancestors` stack and returns
    /// the child's compiled state so the caller can extract bytecode, constants,
    /// upvalue info, and error state.
    pub(crate) fn pop_scope(&mut self) -> CompilerState<'src> {
        // Parameters and the locals of the function body are still open.
        self.code.close_locals();

        let child_state = CompilerState {
            code: core::mem::take(&mut self.code),
            locals: core::mem::take(&mut self.locals),
            scope_depth: self.scope_depth,
            upvalues: self.upvalues,
            num_upvalues: self.num_upvalues,
            enclosing_class: self.enclosing_class.take(),
            current_loop: self.current_loop.take(),
            diagnostics: core::mem::take(&mut self.diagnostics),
            had_error: self.had_error,
            first_error_line: self.first_error_line,
            in_function: self.in_function,
            num_attributes: self.num_attributes,
            attributes: self.attributes.take(),
            _phantom: core::marker::PhantomData,
        };

        // Restore parent state
        let parent_state = self
            .ancestors
            .pop()
            .expect("pop_scope called without matching push_scope");
        self.code = parent_state.code;
        self.locals = parent_state.locals;
        self.scope_depth = parent_state.scope_depth;
        self.upvalues = parent_state.upvalues;
        self.num_upvalues = parent_state.num_upvalues;
        self.enclosing_class = parent_state.enclosing_class;
        self.current_loop = parent_state.current_loop;
        self.diagnostics = parent_state.diagnostics;
        self.had_error = parent_state.had_error;
        self.first_error_line = parent_state.first_error_line;
        self.in_function = parent_state.in_function;
        self.num_attributes = parent_state.num_attributes;
        self.attributes = parent_state.attributes;

        child_state
    }

    /// Check if we're inside a class by walking up the ancestor chain.
    pub(crate) fn is_in_class(&self) -> bool {
        if self.enclosing_class.is_some() {
            return true;
        }
        self.ancestors.iter().any(|a| a.enclosing_class.is_some())
    }

    /// Whether this is the body of a constructor itself, and not that of a
    /// function inside of it.
    pub(crate) fn is_initializer(&self) -> bool {
        // The class belongs to the scope around its methods.
        let class = match self.ancestors.last() {
            Some(parent) => parent.enclosing_class.as_ref(),
            None => None,
        };
        class.is_some_and(|class| class.borrow().is_initializer)
    }

    /// Walk up the ancestor chain to find the enclosing class info.
    /// Checks the current scope first, then ancestors from innermost to outermost.
    pub(crate) fn get_enclosing_class(&self) -> Option<Rc<RefCell<ClassInfo>>> {
        if let Some(ref class) = self.enclosing_class {
            return Some(class.clone());
        }
        for ancestor in self.ancestors.iter().rev() {
            if let Some(ref class) = ancestor.enclosing_class {
                return Some(class.clone());
            }
        }
        None
    }

    /// Find the index of the ancestor whose scope contains the enclosing class.
    /// Returns `None` if there is no enclosing class, or `Some(idx)` where idx
    /// is an index into `self.ancestors`.
    pub(crate) fn find_enclosing_class_ancestor(&self) -> Option<usize> {
        if self.enclosing_class.is_some() {
            // The current scope has the class — not an ancestor.
            return None;
        }
        for (i, ancestor) in self.ancestors.iter().enumerate().rev() {
            if ancestor.enclosing_class.is_some() {
                return Some(i);
            }
        }
        None
    }

    /// Compile the source code of a module.
    pub fn compile(
        vm: &'src dyn CompilationContext,
        source: &'src str,
    ) -> Result<CompiledUnit, CompileError> {
        let parsed = parse(source);
        // Warnings alone don't stop the compilation.
        if parsed
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(compile_error(vm, source, parsed.diagnostics));
        }

        let mut compiler = Compiler::new(vm, source);
        compiler.compile_module_ast(&parsed.module);

        // Use usize::MAX as a sentinel span for synthetic trailer instructions so
        // that the debug-hook line table maps them to 0 (skipped by the hook),
        // preventing breakpoints on user lines from re-firing on these epilogue bytes.
        compiler.emit_at(Instruction::EndModule, Span::point(usize::MAX));
        compiler.emit_at(Instruction::Null, Span::point(usize::MAX));
        compiler.emit_at(Instruction::Return, Span::point(usize::MAX));
        compiler.finish(parsed.diagnostics)
    }

    /// Compile a single expression to a function that returns its value.
    pub fn compile_expression(
        vm: &'src dyn CompilationContext,
        source: &'src str,
    ) -> Result<CompiledUnit, CompileError> {
        let expr = parse_expression(source).map_err(|d| compile_error(vm, source, d))?;

        let mut compiler = Compiler::new(vm, source);
        compiler.compile_expr_ast(&expr);
        compiler.emit_at(Instruction::Return, expr.span);
        compiler.finish(Vec::new())
    }

    /// Finish the top-level code.
    fn finish(mut self, mut diagnostics: Vec<Diagnostic>) -> Result<CompiledUnit, CompileError> {
        self.check_undefined_variables();

        // Register module variables with VM
        let vm_count = self.vm.module_variable_count();
        for var in &self.module_variables {
            self.vm.define_module_variable(&var.name);
        }
        self.vm
            .init_module_variables(vm_count + self.module_variables.len());

        if self.had_error {
            diagnostics.extend(self.diagnostics);
            return Err(compile_error(self.vm, self.source, diagnostics));
        }

        self.code.close_locals();
        Ok(CompiledUnit {
            function: self
                .code
                .into_function(String::from("(script)"), 0, Vec::new()),
            debug_classes: self.debug_classes,
        })
    }
}

fn compile_error(
    vm: &dyn CompilationContext,
    source: &str,
    diagnostics: Vec<Diagnostic>,
) -> CompileError {
    CompileError {
        diagnostics,
        source: source.to_string(),
        module: vm.module_name(),
    }
}
