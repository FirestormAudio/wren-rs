//! The module `meta`, which compiles code at run time.

use crate::heap::{Closure, List};
use crate::loader::LoadError;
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
    // The copy, and what replaces bytes that aren't valid.
    let size = vm.bytes(args[1]).map_or(0, <[u8]>::len) * 4;
    vm.heap.check_available(size)?;
    let Some(source) = vm.c_string(args[1]) else {
        return vm.raise("Source code must be a string.");
    };
    // The code belongs to the module that called the method of `Meta` which
    // called this.
    let [.., caller, _] = vm.frames[..] else {
        return vm.raise("This has to be called from a method.");
    };
    let module = vm.module_of(caller.closure);
    vm.check_source(&source)?;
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
    if vm.bytes(args[1]).is_none() {
        return vm.raise("Module name must be a string.");
    }
    let Some(module) = vm.program.find_module(Some(&vm.text(args[1]))) else {
        return Ok(Value::NULL);
    };
    let names = vm.program.modules[module].variable_names();
    let mut items = vm.heap.with_capacity(names.len())?;
    for name in names {
        items.push(vm.heap.try_string(name.as_bytes())?);
    }
    Ok(vm.heap.try_new_list(List { items })?.into())
}
