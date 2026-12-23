//! The module `meta`, which compiles code at run time.

use crate::heap::{Closure, Heap, List};
use crate::loader::{LoadError, Module};
use crate::modules::BuiltIn;
use crate::value::Value;
use crate::vm::{Raised, Vm};

pub(super) const MODULE: BuiltIn = BuiltIn {
    name: "meta",
    source: include_str!("meta.wren"),
    find_foreign: |class, is_static, signature| match (class, is_static, signature) {
        ("Meta", true, "compile_(_,_,_)") => Some(compile),
        ("Meta", true, "getModuleVariables_(_)") => Some(module_variables),
        _ => None,
    },
};

/// The arguments are the source code, whether it is an expression, and whether to
/// report errors. Returns `null` if it does not compile.
fn compile(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let Some(source) = vm.c_string(args[1])? else {
        return vm.raise("Source code must be a string.");
    };
    // The code belongs to the module that called the method of `Meta` which
    // called this.
    let [.., caller, _] = vm.frames[..] else {
        return vm.raise("This has to be called from a method.");
    };
    let module = vm.module_of(caller.closure);
    vm.check_source(&source, source.capacity())?;
    // Compiling takes much longer than reading the text.
    vm.spend_work(source.len().saturating_mul(100));
    match vm.load(module, &source, args[2] == Value::TRUE) {
        Ok(function) => {
            let closure = Closure {
                function,
                ..Closure::default()
            };
            Ok(vm.heap.new_closure(closure).into())
        }
        Err(LoadError::OutOfMemory) => vm.raise("Out of memory."),
        Err(LoadError::Compile(error)) => {
            if args[3] == Value::TRUE {
                (vm.config.compile_error)(&error);
            }
            Ok(Value::NULL)
        }
    }
}

/// The names of the variables of a module, or `null` if it is not loaded.
fn module_variables(vm: &mut Vm, args: &[Value]) -> Result<Value, Raised> {
    let Some(name) = vm.bytes(args[1]) else {
        return vm.raise("Module name must be a string.");
    };
    let mut modules = vm.program.modules.iter();
    let is_module = |module: &Module| {
        let module = module.name.as_deref();
        module.is_some_and(|module| is_text(name, module))
    };
    let Some(module) = modules.position(is_module) else {
        return Ok(Value::NULL);
    };
    vm.spend_work(name.len());
    let names = || vm.program.modules[module].variable_names();
    let count = names().len();
    vm.spend_work(count * 32);
    // Each of them could fit where not all do.
    let size = names().map(str::len).sum::<usize>() + count * size_of::<Value>();
    let size = size + Heap::chunks_for_strings(count);
    vm.heap.check_available(size)?;
    let mut items = vm.heap.with_capacity(count)?;
    for name in names() {
        items.push(vm.heap.try_string(name.as_bytes())?);
    }
    Ok(vm.heap.try_new_list(List { items })?.into())
}

/// Whether a string is this text for the user, like [`Vm::text`].
fn is_text(string: &[u8], text: &str) -> bool {
    let mut rest = Some(text);
    for chunk in string.utf8_chunks() {
        rest = rest.and_then(|rest| rest.strip_prefix(chunk.valid()));
        if !chunk.invalid().is_empty() {
            rest = rest.and_then(|rest| rest.strip_prefix(char::REPLACEMENT_CHARACTER));
        }
    }
    rest == Some("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_compared_with_text_like_they_are_shown() {
        let strings: [&[u8]; 8] = [
            b"",
            b"a",
            b"ab",
            b"a\xffb",
            b"\xe2\x82",
            b"\xe2\x82a",
            b"\xff\xff",
            "\u{fffd}".as_bytes(),
        ];
        for string in strings {
            for other in strings {
                let text = alloc::string::String::from_utf8_lossy(other);
                let shown = alloc::string::String::from_utf8_lossy(string);
                assert_eq!(is_text(string, &text), shown == text);
            }
        }
    }
}
