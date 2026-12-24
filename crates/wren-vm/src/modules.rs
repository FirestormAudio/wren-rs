//! Importing modules, and the modules that are part of the VM.

#[cfg(feature = "meta")]
mod meta;
#[cfg(feature = "random")]
mod random;

use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
#[cfg(feature = "meta")]
use core::str::Utf8Chunk;

use crate::heap::Closure;
use crate::loader::LoadError;
use crate::value::{Id, Value};
use crate::vm::{ForeignMethod, Raised, Vm};

/// A module that is part of the VM.
struct BuiltIn {
    name: &'static str,
    source: &'static str,
    find_foreign: FindForeign,
}

/// Finds a foreign method by the name of its class, whether it is static, and its
/// signature.
pub(crate) type FindForeign = fn(&str, bool, &str) -> Option<ForeignMethod>;

/// The signature of the static method that creates the objects of a foreign class.
/// It gets the arguments of the constructor.
pub(crate) const ALLOCATE: &str = "<allocate>";

const BUILT_IN: &[BuiltIn] = &[
    #[cfg(feature = "meta")]
    meta::MODULE,
    #[cfg(feature = "random")]
    random::MODULE,
];

/// The source code of a module that is about to run.
pub(crate) struct Loaded {
    name: String,
    source: Cow<'static, str>,
    find_foreign: Option<FindForeign>,
}

impl Vm {
    /// Import the module that is named by the string in a stack slot. If it has to
    /// run first, returns its closure, which is then also in the slot, and where the
    /// code starts.
    pub(crate) fn import(
        &mut self,
        importer: Id<Closure>,
        base: u32,
        slot: usize,
    ) -> Result<Option<(Id<Closure>, u32)>, Raised> {
        // If there was too little memory for the source code, the instruction runs again.
        let (loaded, is_repeated) = match self.host.loaded.take() {
            Some(loaded) => (loaded, true),
            None => match self.find_import(importer, slot)? {
                Some(loaded) => (loaded, false),
                None => return Ok(None),
            },
        };
        if self.heap.should_collect() {
            // If there is too much, the next check fails.
            let _ = self.collect_garbage(Some((importer, base)), false);
            self.error = Value::NULL;
        }
        if self.check_source(&loaded.source, 0).is_err() || self.heap.is_too_large() {
            if is_repeated {
                self.heap.take_shortage();
                self.error = self.messages.out_of_memory;
                return Err(Raised);
            }
            self.host.loaded = Some(loaded);
            // What the check lacked decides how much has to be free.
            return Err(self.heap.fail_until_collected());
        }
        let Loaded {
            name,
            source,
            find_foreign,
        } = loaded;
        let module = self.module(Some(&name));
        self.program.modules[module].find_foreign = find_foreign;
        let function = match self.load(module, &source, false) {
            Ok(function) => function,
            Err(LoadError::Compile(error)) => {
                (self.config.compile_error)(&error);
                return self.raise(&format!("Could not compile module '{name}'."));
            }
            Err(LoadError::OutOfMemory) => return self.raise("Out of memory."),
        };
        let closure = self.heap.new_closure(Closure {
            function,
            ..Closure::default()
        });
        self.stack[slot] = closure.into();
        Ok(Some((closure, self.functions[function.0 as usize].start)))
    }

    /// Load the source code of a module, unless it was imported before.
    fn find_import(
        &mut self,
        importer: Id<Closure>,
        slot: usize,
    ) -> Result<Option<Loaded>, Raised> {
        let name = self.text(self.stack[slot]);
        let importer = self.module_of(importer);
        let importer = self.program.modules[importer].name.clone();
        let importer = importer.unwrap_or_default();
        let resolved = match &mut self.config.resolve_module {
            Some(resolve) => resolve(&importer, &name),
            None => Some(name.clone()),
        };
        let Some(name) = resolved else {
            return self.raise(&format!(
                "Could not resolve module '{name}' imported from '{importer}'."
            ));
        };
        if let Some(module) = self.program.find_module(Some(&name)) {
            self.last_module = module;
            return Ok(None);
        }

        let mut find_foreign = None;
        let load = self.config.load_module.as_mut();
        let source = load.and_then(|load| load(&name));
        let source = match source.or_else(|| self.host.declarations(&name)) {
            Some(source) => Cow::Owned(source),
            None => match BUILT_IN.iter().find(|module| module.name == name) {
                Some(module) => {
                    find_foreign = Some(module.find_foreign);
                    Cow::Borrowed(module.source)
                }
                None => return self.raise(&format!("Could not load module '{name}'.")),
            },
        };
        Ok(Some(Loaded {
            name,
            source,
            find_foreign,
        }))
    }

    /// A variable of the module that was imported last.
    #[inline(never)]
    pub(crate) fn import_variable(&mut self, name: Value) -> Result<Value, Raised> {
        let name = self.text(name);
        if let Some(value) = self.program.variable(self.last_module, &name) {
            return Ok(value);
        }
        let module = self.program.modules[self.last_module].name.as_deref();
        let module = module.unwrap_or_default();
        self.raise(&format!(
            "Could not find a variable named '{name}' in module '{module}'."
        ))
    }

    /// The module that the function of a closure is in.
    pub(crate) fn module_of(&self, closure: Id<Closure>) -> usize {
        self.functions[self.heap.closure(closure).function.0 as usize].module
    }

    /// The text of a string up to the first NUL, which is where it ends for
    /// upstream's foreign methods.
    #[cfg(feature = "meta")]
    fn c_string(&mut self, value: Value) -> Result<Option<String>, Raised> {
        let Some(bytes) = self.bytes(value) else {
            return Ok(None);
        };
        let end = bytes.iter().position(|&byte| byte == 0);
        let end = end.unwrap_or(bytes.len());
        // What replaces bytes that aren't valid can be longer than they are.
        let invalid = |chunk: &Utf8Chunk| !chunk.invalid().is_empty();
        let count = bytes[..end].utf8_chunks().filter(invalid).count();
        let len = end + count * char::REPLACEMENT_CHARACTER.len_utf8();
        self.heap.check_available(len)?;
        let mut text = String::with_capacity(len);
        for chunk in self.bytes(value).unwrap_or_default()[..end].utf8_chunks() {
            text.push_str(chunk.valid());
            if invalid(&chunk) {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        Ok(Some(text))
    }
}
