//! Constant pools — interned strings and compiled functions.
//!
//! During compilation, strings are deduplicated in a [`StringPool`] and
//! function bodies are stored in a [`FunctionPool`].  Both are indexed by
//! lightweight `Copy` ids ([`StringId`] / [`FunctionId`]) that live inside
//! [`crate::value::Value`].

use alloc::vec::Vec;
use hashbrown::HashMap;

use crate::function::ObjFunction;
use crate::value::{FunctionId, StringId, Value};

/// Interned string storage.
///
/// Strings are deduplicated by content: calling [`intern`](StringPool::intern)
/// twice with the same bytes returns the same [`StringId`].
///
/// Internally uses a `HashMap` for O(1) deduplication on insert and a `Vec`
/// for O(1) lookup by [`StringId`].
pub struct StringPool {
    /// Ordered storage — `entries[id.index()]` is the byte content for that id.
    entries: Vec<Vec<u8>>,
    /// Reverse map: byte content → id, used to deduplicate on insert.
    index: HashMap<Vec<u8>, StringId>,
}

impl StringPool {
    /// Create an empty pool.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    /// Intern a string, returning its [`StringId`].
    ///
    /// If a string with the same content already exists, the existing id is
    /// returned.
    pub fn intern(&mut self, s: &str) -> StringId {
        self.intern_bytes(s.as_bytes().to_vec())
    }

    /// Intern raw bytes, returning a [`StringId`].
    pub fn intern_bytes(&mut self, bytes: Vec<u8>) -> StringId {
        if let Some(&id) = self.index.get(&bytes) {
            return id;
        }
        let id = StringId::from_raw(self.entries.len() as u32);
        self.index.insert(bytes.clone(), id);
        self.entries.push(bytes);
        id
    }

    /// Intern a string and wrap the result as a [`Value::String`].
    pub fn intern_value(&mut self, s: &str) -> Value {
        Value::String(self.intern(s))
    }

    /// Intern raw bytes and wrap the result as a [`Value::String`].
    pub fn intern_bytes_value(&mut self, bytes: Vec<u8>) -> Value {
        Value::String(self.intern_bytes(bytes))
    }

    /// Look up the raw bytes for a string id.
    ///
    /// # Panics
    /// Panics if `id` is out of bounds.
    #[inline]
    pub fn get(&self, id: StringId) -> &[u8] {
        &self.entries[id.index() as usize]
    }
}

impl Default for StringPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Compiled function storage.
///
/// Functions are *not* deduplicated — each call to [`store`](FunctionPool::store)
/// always allocates a new slot.
pub struct FunctionPool {
    functions: Vec<ObjFunction>,
}

impl FunctionPool {
    /// Create an empty pool.
    pub fn new() -> Self {
        Self {
            functions: Vec::new(),
        }
    }

    /// Store a compiled function, returning its [`FunctionId`].
    pub fn store(&mut self, function: ObjFunction) -> FunctionId {
        let id = FunctionId::from_raw(self.functions.len() as u32);
        self.functions.push(function);
        id
    }

    /// Look up a function by id.
    ///
    /// # Panics
    /// Panics if `id` is out of bounds.
    #[inline]
    pub fn get(&self, id: FunctionId) -> &ObjFunction {
        &self.functions[id.index() as usize]
    }
}

impl Default for FunctionPool {
    fn default() -> Self {
        Self::new()
    }
}
