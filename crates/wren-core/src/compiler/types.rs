//! Compiler internal types
//!
//! Supporting data structures for the Wren compiler.

use core::cell::RefCell;
use std::rc::Rc;

use crate::compiler::Instruction;
use crate::value::Value;
use wren_syntax::ast::Diagnostic;

// ─── Types formerly in lexer.rs ──────────────────────────────────────────────

/// Index into the compiler's locals array (compile-time)
#[derive(Debug, Clone, Copy)]
pub(crate) struct LocalIndex(pub(crate) usize);

/// Stack slot position at runtime (after adjustment for module-level)
#[derive(Debug, Clone, Copy)]
pub(crate) struct StackSlot(pub(crate) usize);

impl LocalIndex {
    /// Convert a local index to a runtime stack slot.
    /// Local 0 always contains the closure/receiver and is always on the stack.
    pub(crate) fn to_stack_slot(self, _in_function: bool) -> StackSlot {
        StackSlot(self.0)
    }
}

impl StackSlot {
    pub(crate) fn as_u8(self) -> u8 {
        self.0 as u8
    }
}

/// Method MethodSignature type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MethodSignatureType {
    Method,
    Getter,
    Setter,
    Subscript,
    SubscriptSetter,
    Initializer,
}

/// A method MethodSignature that uniquely identifies a method
#[derive(Debug, Clone)]
pub(crate) struct MethodSignature {
    pub(crate) name: String,
    pub(crate) sig_type: MethodSignatureType,
    pub(crate) arity: usize,
}

impl MethodSignature {
    pub(crate) fn new(name: String, sig_type: MethodSignatureType, arity: usize) -> Self {
        Self {
            name,
            sig_type,
            arity,
        }
    }

    pub(crate) fn to_signature_string(&self) -> String {
        let mut result = String::new();
        match self.sig_type {
            MethodSignatureType::Getter => {
                result.push_str(&self.name);
            }
            MethodSignatureType::Method => {
                result.push_str(&self.name);
                result.push('(');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(')');
            }
            MethodSignatureType::Setter => {
                result.push_str(&self.name);
                result.push_str("=(_)");
            }
            MethodSignatureType::Subscript => {
                result.push_str(&self.name);
                result.push('[');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(']');
            }
            MethodSignatureType::SubscriptSetter => {
                result.push_str(&self.name);
                result.push('[');
                for i in 0..(self.arity - 1) {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push_str("]=(_)");
            }
            MethodSignatureType::Initializer => {
                result.push_str("init ");
                result.push_str(&self.name);
                result.push('(');
                for i in 0..self.arity {
                    if i > 0 {
                        result.push(',');
                    }
                    result.push('_');
                }
                result.push(')');
            }
        }
        result
    }
}

// ─── Compiler types ──────────────────────────────────────────────────────────

/// A resolved variable reference
#[derive(Debug, Clone, Copy)]
pub(crate) enum Variable {
    Local(LocalIndex),
    Upvalue(usize),
    Module,
}

/// Local variable
#[derive(Clone)]
pub(crate) struct Local {
    pub(crate) name: String,
    pub(crate) depth: i32,
    pub(crate) is_upvalue: bool,
}

/// Upvalue captured from enclosing function
#[derive(Clone, Copy)]
pub(crate) struct CompilerUpvalue {
    pub(crate) is_local: bool,
    pub(crate) index: usize,
}

pub(crate) const MAX_UPVALUES: usize = 256;

/// The most arguments a method can take: the C VM has opcodes for 0 to 16.
pub(crate) const MAX_ARGUMENTS: u8 = 16;

/// Where a class variable is stored (matching C wren's Variable struct)
#[derive(Debug, Clone, Copy)]
pub(crate) enum ClassVariable {
    Local(usize),
    Module(usize),
}

/// Debug info for one local variable: its name, stack slot, and live range.
/// The range is in compiler instruction-index space when produced by the
/// compiler, and remapped to serialized byte offsets by `serialize`.
#[derive(Debug, Clone)]
pub struct DebugLocal {
    pub name: String,
    pub slot: u8,
    pub start: u32,
    pub end: u32,
}

/// Debug info for one class: its name and field names (by slot index).
#[derive(Debug, Clone)]
pub struct DebugClass {
    pub name: String,
    pub fields: Vec<String>,
}

// ── Attribute map (plain Rust, replaces ObjMap/ObjList arena objects) ────

/// A single attribute group: `group → {key → [values]}`.
///
/// For ungrouped attributes, the `group` key is `Value::Null`.
#[derive(Clone)]
pub(crate) struct AttributeGroup {
    pub(crate) key: Value,
    pub(crate) entries: Vec<AttributeEntry>,
}

/// A single key → [values] pair inside an attribute group.
#[derive(Clone)]
pub(crate) struct AttributeEntry {
    pub(crate) key: Value,
    pub(crate) values: Vec<Value>,
}

/// A compile-time map of attributes (replaces arena `ObjMap`/`ObjList` usage).
///
/// Structure mirrors what the C VM expects at runtime:
///   `{group → {key → [value, ...]}}`
///
/// Groups are identified by `Value` keys. Within each group, entries are
/// identified by `Value` keys and collect zero or more values.
#[derive(Clone)]
pub(crate) struct AttributeMap {
    pub(crate) groups: Vec<AttributeGroup>,
}

impl AttributeMap {
    pub(crate) fn new() -> Self {
        Self { groups: Vec::new() }
    }

    /// Returns true if the map contains any entries.
    pub(crate) fn has_entries(&self) -> bool {
        self.groups.iter().any(|g| !g.entries.is_empty())
    }

    /// Add a value for `(group, key)`, creating the group/key if needed.
    pub(crate) fn add(&mut self, group: Value, key: Value, value: Value) {
        // Find or create group.
        let grp = if let Some(g) = self.groups.iter_mut().find(|g| g.key == group) {
            g
        } else {
            self.groups.push(AttributeGroup {
                key: group,
                entries: Vec::new(),
            });
            self.groups.last_mut().unwrap()
        };

        // Find or create entry within group.
        if let Some(entry) = grp.entries.iter_mut().find(|e| e.key == key) {
            entry.values.push(value);
        } else {
            grp.entries.push(AttributeEntry {
                key,
                values: vec![value],
            });
        }
    }
}

/// Class compilation context
pub(crate) struct ClassInfo {
    pub(crate) name: String,
    pub(crate) fields: Vec<String>,
    pub(crate) is_foreign: bool,
    pub(crate) class_variable: ClassVariable,
    pub(crate) in_static: bool,
    pub(crate) is_initializer: bool,
    pub(crate) current_signature: Option<MethodSignature>,
    pub(crate) class_attributes: Option<AttributeMap>,
    /// Per-method attribute storage: (signature_key, attributes_for_that_method).
    pub(crate) method_attr_list: Vec<(Value, AttributeMap)>,
    pub(crate) methods: Vec<(String, bool)>,
}

impl ClassInfo {
    pub(crate) fn new(name: String, class_variable: ClassVariable) -> Self {
        ClassInfo {
            name,
            fields: Vec::new(),
            is_foreign: false,
            class_variable,
            in_static: false,
            is_initializer: false,
            current_signature: None,
            class_attributes: None,
            method_attr_list: Vec::new(),
            methods: Vec::new(),
        }
    }

    pub(crate) fn new_foreign(name: String, class_variable: ClassVariable) -> Self {
        ClassInfo {
            name,
            fields: Vec::new(),
            class_variable,
            is_foreign: true,
            in_static: false,
            is_initializer: false,
            current_signature: None,
            class_attributes: None,
            method_attr_list: Vec::new(),
            methods: Vec::new(),
        }
    }

    pub(crate) fn add_field(&mut self, name: String) -> Option<usize> {
        if let Some(index) = self.fields.iter().position(|f| f == &name) {
            Some(index)
        } else {
            if self.fields.len() >= 255 {
                return None;
            }
            self.fields.push(name.clone());
            Some(self.fields.len() - 1)
        }
    }

    /// Store per-method attributes into the class's method attribute list.
    ///
    /// The key is the full signature including prefixes like "foreign static ".
    pub(crate) fn store_method_attributes(
        &mut self,
        vm: &dyn crate::compiler::CompilationContext,
        method_signature: &str,
        is_foreign: bool,
        is_static: bool,
        source_attrs: &AttributeMap,
    ) {
        let prefix = match (is_foreign, is_static) {
            (true, true) => "foreign static ",
            (true, false) => "foreign ",
            (false, true) => "static ",
            (false, false) => "",
        };
        let full_signature = format!("{prefix}{method_signature}");
        let sig_key = vm.new_string(&full_signature);
        self.method_attr_list.push((sig_key, source_attrs.clone()));
    }
}

/// Loop tracking information for break/continue statements
pub(crate) struct Loop {
    pub(crate) start: usize,
    pub(crate) exit_jump: usize,
    pub(crate) body: usize,
    pub(crate) scope_depth: i32,
    pub(crate) enclosing: Option<Box<Loop>>,
}

/// Module-level variable tracking
#[derive(Clone)]
pub(crate) struct ModuleVariable {
    pub(crate) name: String,
    pub(crate) value: Option<Value>,
    pub(crate) index: usize,
    /// Span of the first use of this variable (for error reporting on undefined forward refs)
    pub(crate) first_use_span: Option<wren_syntax::span::Span>,
}

/// Saved compiler state for an ancestor scope.
///
/// When entering a child scope (method body, function literal), the current
/// compiler's per-scope state is saved into a `CompilerState` and pushed onto
/// the `ancestors` stack. When the child finishes, the state is popped and
/// restored. This replaces the old `parent: *mut Compiler` raw pointer chain
/// with a fully safe, index-based approach.
pub(crate) struct CompilerState<'src> {
    pub(crate) bytecode: Vec<Instruction>,
    pub(crate) constants: Vec<Value>,
    pub(crate) source_spans: Vec<wren_syntax::span::Span>,
    pub(crate) debug_locals: Vec<DebugLocal>,
    /// Currently-open locals: (name, slot, start_ip) awaiting a scope close.
    pub(crate) open_locals: Vec<(String, u8, u32)>,
    pub(crate) locals: Vec<Local>,
    pub(crate) scope_depth: i32,
    pub(crate) upvalues: [CompilerUpvalue; MAX_UPVALUES],
    pub(crate) num_upvalues: usize,
    pub(crate) enclosing_class: Option<Rc<RefCell<ClassInfo>>>,
    pub(crate) current_loop: Option<Box<Loop>>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) had_error: bool,
    pub(crate) first_error_line: usize,
    pub(crate) in_function: bool,
    pub(crate) num_attributes: usize,
    pub(crate) attributes: Option<AttributeMap>,
    /// Phantom to carry the lifetime (needed because ClassInfo may borrow 'src indirectly)
    pub(crate) _phantom: core::marker::PhantomData<&'src ()>,
}

impl CompilerState<'_> {
    /// Resolve a local variable by name within this saved scope.
    pub(crate) fn resolve_local(&self, name: &str) -> Option<usize> {
        for (i, local) in self.locals.iter().enumerate().rev() {
            if local.name == name {
                return Some(i);
            }
        }
        None
    }

    /// Add an upvalue to this saved scope's function, returning the upvalue index.
    /// Deduplicates existing upvalues with the same properties.
    pub(crate) fn add_upvalue(&mut self, is_local: bool, index: usize) -> usize {
        for i in 0..self.num_upvalues {
            let upvalue = &self.upvalues[i];
            if upvalue.index == index && upvalue.is_local == is_local {
                return i;
            }
        }

        if self.num_upvalues >= MAX_UPVALUES {
            // Can't report error here; caller will handle
            return 0;
        }

        self.upvalues[self.num_upvalues] = CompilerUpvalue { is_local, index };
        self.num_upvalues += 1;
        self.num_upvalues - 1
    }
}
