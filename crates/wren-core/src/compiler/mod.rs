//! Wren compiler
//!
//! This module implements a two-pass compiler that first parses Wren source code
//! into an AST (via `wren-syntax`) and then walks the AST to emit bytecode.

mod codegen_ast;
mod codegen_class;
mod codegen_expr;
mod context;
mod emit;
pub(crate) mod escape_analysis;
mod instruction;
pub(crate) mod optimize;
mod optimize_fold;
mod scalar_replacement;
pub(crate) mod types;

pub use instruction::Instruction;

#[cfg(test)]
mod tests;

use core::cell::RefCell;
use std::rc::Rc;

use wren_syntax::ast::Diagnostic;
use wren_syntax::span::Span;

use crate::error::{WrenError, WrenResult};
use crate::value::Value;
pub use context::CompilationContext;

use types::*;

/// What a successful [`Compiler::compile`] yields: the bytecode, the constant
/// pool, a span per instruction, and the debug local / class tables.
pub type CompiledUnit = (
    Vec<Instruction>,
    Vec<Value>,
    Vec<Span>,
    Vec<DebugLocal>,
    Vec<DebugClass>,
);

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

    /// Bytecode being generated
    pub(crate) bytecode: Vec<Instruction>,

    /// Constant table
    pub(crate) constants: Vec<Value>,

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

    /// Source spans for each bytecode instruction
    pub(crate) source_spans: Vec<Span>,

    /// Per-local debug info accumulated for the current function.
    pub(crate) debug_locals: Vec<DebugLocal>,

    /// Currently-open locals: (name, slot, start_ip) awaiting a scope close.
    pub(crate) open_locals: Vec<(String, u8, u32)>,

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
            bytecode: Vec::new(),
            constants: Vec::new(),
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
            source_spans: Vec::new(),
            debug_locals: Vec::new(),
            open_locals: Vec::new(),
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
            bytecode: core::mem::take(&mut self.bytecode),
            constants: core::mem::take(&mut self.constants),
            source_spans: core::mem::take(&mut self.source_spans),
            debug_locals: core::mem::take(&mut self.debug_locals),
            open_locals: core::mem::take(&mut self.open_locals),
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
        self.bytecode = Vec::new();
        self.constants = Vec::new();
        self.source_spans = Vec::new();
        self.debug_locals = Vec::new();
        self.open_locals = Vec::new();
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
        // Flush any still-open locals (params + function-body scope) before
        // capturing child state.  End ip = current bytecode length.
        #[cfg(feature = "debug")]
        {
            let end = self.bytecode.len() as u32;
            for (name, slot, start) in core::mem::take(&mut self.open_locals) {
                self.debug_locals.push(DebugLocal {
                    name,
                    slot,
                    start,
                    end,
                });
            }
        }

        let child_state = CompilerState {
            bytecode: core::mem::take(&mut self.bytecode),
            constants: core::mem::take(&mut self.constants),
            source_spans: core::mem::take(&mut self.source_spans),
            debug_locals: core::mem::take(&mut self.debug_locals),
            open_locals: core::mem::take(&mut self.open_locals),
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
        self.bytecode = parent_state.bytecode;
        self.constants = parent_state.constants;
        self.source_spans = parent_state.source_spans;
        self.debug_locals = parent_state.debug_locals;
        self.open_locals = parent_state.open_locals;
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

    /// Compile source code
    pub fn compile(
        vm: &'src dyn CompilationContext,
        source: &'src str,
    ) -> WrenResult<CompiledUnit> {
        use wren_syntax::parser::parse;

        log::debug!("Starting compile, source length = {} bytes", source.len());

        // Phase 1: parse source → AST
        let parse_result = parse(source);

        let has_parse_errors = parse_result
            .diagnostics
            .iter()
            .any(|d| d.severity == wren_syntax::ast::Severity::Error);

        if has_parse_errors {
            let module_name = vm
                .current_module_name()
                .unwrap_or_else(|| String::from("main"));
            return Err(WrenError::Compile {
                diagnostics: parse_result.diagnostics,
                source: String::from(source),
                module: module_name,
            });
        }

        // Phase 2: AST → bytecode
        let mut compiler = Compiler::new(vm, source);

        let success = compiler.compile_module_ast(&parse_result.module);

        // Register module variables with VM
        let vm_count = vm.module_variable_count();
        for var in &compiler.module_variables {
            vm.define_module_variable(&var.name);
        }
        vm.init_module_variables(vm_count + compiler.module_variables.len());

        // Phase 3: Bytecode optimization passes (constant folding, peephole, DCE)
        // Run before appending the EndModule/Null/Return trailer so the optimizer
        // only sees user code.
        if success && !compiler.had_error {
            let intern_fn = |name: &str| -> u32 { vm.intern_method(name) };
            optimize::optimize(
                &mut compiler.bytecode,
                &mut compiler.constants,
                &mut compiler.source_spans,
                &intern_fn,
            );
            log::debug!(
                "compile: optimized to {} instructions, {} constants",
                compiler.bytecode.len(),
                compiler.constants.len()
            );
        }

        // Use usize::MAX as a sentinel span for synthetic trailer instructions so
        // that the debug-hook line table maps them to 0 (skipped by the hook),
        // preventing breakpoints on user lines from re-firing on these epilogue bytes.
        compiler.emit_at(Instruction::EndModule, Span::point(usize::MAX));
        compiler.emit_at(Instruction::Null, Span::point(usize::MAX));
        compiler.emit_at(Instruction::Return, Span::point(usize::MAX));

        if !success || compiler.had_error {
            // Merge parse diagnostics with codegen diagnostics
            let mut all_diagnostics = parse_result.diagnostics;
            all_diagnostics.extend(compiler.diagnostics);

            let module_name = vm
                .current_module_name()
                .unwrap_or_else(|| String::from("main"));
            Err(WrenError::Compile {
                diagnostics: all_diagnostics,
                source: String::from(source),
                module: module_name,
            })
        } else {
            #[cfg(feature = "debug")]
            {
                let end = compiler.bytecode.len() as u32;
                for (name, slot, start) in core::mem::take(&mut compiler.open_locals) {
                    compiler.debug_locals.push(DebugLocal {
                        name,
                        slot,
                        start,
                        end,
                    });
                }
            }
            Ok((
                compiler.bytecode,
                compiler.constants,
                compiler.source_spans,
                core::mem::take(&mut compiler.debug_locals),
                core::mem::take(&mut compiler.debug_classes),
            ))
        }
    }
}
