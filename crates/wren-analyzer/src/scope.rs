//! Scope tracking and symbol table for the analyzer.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use wren_syntax::span::Span;

/// Represents a declared symbol.
#[derive(Debug, Clone)]
pub struct Symbol {
    /// The name of the symbol.
    pub name: String,
    /// Where it was declared.
    pub def_span: Span,
    /// Kind of symbol.
    pub kind: SymbolKind,
    /// Whether the symbol has been referenced.
    pub used: bool,
}

/// Kind of symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    /// A local variable.
    Local,
    /// A module-level variable.
    ModuleVariable,
    /// A class.
    Class,
    /// A method / function.
    Method,
    /// An imported symbol.
    Import,
    /// A for-loop iterator variable.
    LoopVariable,
    /// A parameter.
    Parameter,
}

/// A symbol table tracking nested scopes.
#[derive(Debug)]
pub struct SymbolTable {
    scopes: Vec<Scope>,
}

#[derive(Debug)]
struct Scope {
    symbols: BTreeMap<String, Symbol>,
}

impl SymbolTable {
    pub fn new() -> Self {
        Self {
            scopes: alloc::vec![Scope {
                symbols: BTreeMap::new(),
            }],
        }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(Scope {
            symbols: BTreeMap::new(),
        });
    }

    pub fn pop_scope(&mut self) -> Vec<Symbol> {
        self.scopes
            .pop()
            .map(|s| s.symbols.into_values().collect())
            .unwrap_or_default()
    }

    /// Declare a symbol in the current scope. Returns the previous declaration
    /// at the **same** scope level if one exists.
    pub fn declare(&mut self, name: String, span: Span, kind: SymbolKind) -> Option<Symbol> {
        let scope = self.scopes.last_mut()?;
        let sym = Symbol {
            name: name.clone(),
            def_span: span,
            kind,
            used: false,
        };
        scope.symbols.insert(name, sym)
    }

    /// Look up a symbol, searching from innermost scope outward.
    pub fn resolve(&mut self, name: &str) -> Option<&Symbol> {
        for scope in self.scopes.iter().rev() {
            if let Some(sym) = scope.symbols.get(name) {
                return Some(sym);
            }
        }
        None
    }

    /// Mark a symbol as used (searched from innermost scope outward).
    pub fn mark_used(&mut self, name: &str) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(sym) = scope.symbols.get_mut(name) {
                sym.used = true;
                return;
            }
        }
    }

    /// Return all symbols at the current (innermost) scope.
    pub fn current_scope_symbols(&self) -> impl Iterator<Item = &Symbol> {
        self.scopes
            .last()
            .into_iter()
            .flat_map(|s| s.symbols.values())
    }

    pub fn depth(&self) -> usize {
        self.scopes.len()
    }
}

impl Default for SymbolTable {
    fn default() -> Self {
        Self::new()
    }
}
