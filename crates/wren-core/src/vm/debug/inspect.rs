//! Reads stack frames and values of a stopped program.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};

use super::super::ffi::{self, ObjFiber, WrenVM};
use super::hook::DebugHook;
use super::info::{class_fields, DEBUG_INFO};
use super::session::{FrameInfo, Scope, Variable};

/// Internal per-stop ref-table entry. Lives inside `DebugHook.ref_table`.
pub(super) enum RefTarget {
    Locals { fiber: u64, frame: i32 },
    Module { fiber: u64, frame: i32 },
    Object { value: u64 },
}

/// Local copy of a ref-table target, used to drop the `&mut DebugHook`
/// borrow before calling helpers that read C state (borrow discipline).
pub(super) enum Target {
    Locals(u64, i32),
    Module(u64, i32),
    Object(u64),
}

/// Allocate a new variablesReference in the hook's per-stop table.
pub(super) fn alloc_ref(hook: &mut DebugHook, target: RefTarget) -> i64 {
    let r = hook.next_ref;
    hook.next_ref += 1;
    hook.ref_table.insert(r, target);
    r
}

/// Build the two standard scopes for a frame: Locals and Module.
pub(super) fn build_scopes(hook: &mut DebugHook, fiber: u64, frame: i32) -> Vec<Scope> {
    vec![
        Scope {
            name: "Locals".into(),
            var_ref: alloc_ref(hook, RefTarget::Locals { fiber, frame }),
        },
        Scope {
            name: "Module".into(),
            var_ref: alloc_ref(hook, RefTarget::Module { fiber, frame }),
        },
    ]
}

/// Look up the ref target (copying the small enum to drop the `hook` borrow),
/// then delegate to the appropriate helper.
pub(super) fn build_variables(
    vm: *mut WrenVM,
    hook: &mut DebugHook,
    var_ref: i64,
) -> Vec<Variable> {
    // Copy the target out so the borrow on hook.ref_table ends here.
    let target = match hook.ref_table.get(&var_ref) {
        Some(RefTarget::Locals { fiber, frame }) => Target::Locals(*fiber, *frame),
        Some(RefTarget::Module { fiber, frame }) => Target::Module(*fiber, *frame),
        Some(RefTarget::Object { value }) => Target::Object(*value),
        None => return Vec::new(),
    };
    // hook borrow is now gone — safe to mutate hook via helpers.
    match target {
        Target::Locals(fiber, frame) => locals_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Module(fiber, frame) => module_of(vm, fiber as *mut ObjFiber, hook, frame),
        Target::Object(value) => object_children(vm, hook, value),
    }
}

/// Decide a value's variablesReference: allocates an `Object` ref when the
/// value is expandable (list/map/instance with children), returns 0 otherwise.
pub(super) fn value_ref(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> i64 {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    let has_children = match kind {
        1 => (unsafe { ffi::shimDebugListLen(value) }) > 0,
        2 => (unsafe { ffi::shimDebugMapCount(value) }) > 0,
        3 => (unsafe { ffi::shimDebugInstanceFieldCount(value) }) > 0,
        _ => false,
    };
    if has_children {
        alloc_ref(hook, RefTarget::Object { value })
    } else {
        0
    }
}

/// Enumerate the children of an expandable value (list, map, or instance).
///
/// Two-pass: gather `(name, child_value)` pairs from pure C reads first,
/// then allocate refs (mutating `hook`) in a second pass.
pub(super) fn object_children(vm: *mut WrenVM, hook: &mut DebugHook, value: u64) -> Vec<Variable> {
    let kind = unsafe { ffi::shimDebugValueKind(vm, value) };
    // Pass 1: pure C reads — no hook mutation.
    let mut pairs: Vec<(String, u64)> = Vec::new();
    match kind {
        1 => {
            // List: elements indexed as [0], [1], …
            let n = unsafe { ffi::shimDebugListLen(value) };
            for i in 0..n {
                let cv = unsafe { ffi::shimDebugListAt(value, i) };
                pairs.push((format!("[{i}]"), cv));
            }
        }
        2 => {
            // Map: skip empty/tombstone slots (IS_UNDEFINED key).
            let cap = unsafe { ffi::shimDebugMapCapacity(value) };
            for i in 0..cap {
                if unsafe { ffi::shimDebugMapEntryInUse(value, i) } != 0 {
                    let k = unsafe { ffi::shimDebugMapEntryKey(value, i) };
                    let v = unsafe { ffi::shimDebugMapEntryValue(value, i) };
                    let key_s = cstr(unsafe { ffi::shimDebugRenderValue(vm, k) });
                    pairs.push((key_s, v));
                }
            }
        }
        3 => {
            // Instance: named fields from CLASS_FIELDS registry.
            //
            // The C VM lays out instance fields with INHERITED fields at the
            // LOW indices and the subclass's OWN fields at the HIGH indices
            // (each class's field indices are shifted up by superclass->numFields
            // in wrenBindMethodCode). CLASS_FIELDS only holds the subclass's OWN
            // field names (indexed from 0), so we must offset into names by the
            // count of inherited slots.
            let class = cstr(unsafe { ffi::shimDebugInstanceClassName(vm, value) });
            let names = class_fields(&class).unwrap_or_default();
            let n = unsafe { ffi::shimDebugInstanceFieldCount(value) };
            let inherited = (n as usize).saturating_sub(names.len());
            for i in 0..n {
                let name = if (i as usize) < inherited {
                    format!("field {i}")
                } else {
                    names
                        .get(i as usize - inherited)
                        .cloned()
                        .unwrap_or_else(|| format!("field {i}"))
                };
                let cv = unsafe { ffi::shimDebugInstanceFieldAt(value, i) };
                pairs.push((name, cv));
            }
        }
        _ => {}
    }
    // Pass 2: render + allocate refs (mutates hook).
    pairs
        .into_iter()
        .map(|(name, cv)| {
            let rendered = cstr(unsafe { ffi::shimDebugRenderValue(vm, cv) });
            let child_ref = value_ref(vm, hook, cv);
            Variable {
                name,
                value: rendered,
                var_ref: child_ref,
            }
        })
        .collect()
}

/// Locals in scope at `frame_index` (0 = innermost), rendered as `Variable`s.
/// Two-pass: gather `(name, value_u64)` pairs (pure C reads), then render +
/// allocate refs (may mutate `hook`).
pub(super) fn locals_of(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
) -> Vec<Variable> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index; // display index → raw C frame index
    let fn_ptr = unsafe { ffi::shimDebugFrameFn(fiber, raw) } as usize;
    let ip = unsafe { ffi::shimDebugFrameIp(fiber, raw) };
    if fn_ptr == 0 || ip < 0 {
        return Vec::new();
    }
    let ip = ip as u32;
    // Pass 1: gather (name, value_u64) from pure C reads.
    let pairs: Vec<(String, u64)> = DEBUG_INFO.with(|d| {
        let map = d.borrow();
        let Some(locals) = map.get(&fn_ptr) else {
            return Vec::new();
        };
        locals
            .iter()
            .filter(|l| ip >= l.start && ip < l.end)
            .map(|l| {
                let value = unsafe { ffi::shimDebugSlotValue(fiber, raw, l.slot as c_int) };
                (l.name.clone(), value)
            })
            .collect()
    });
    // Pass 2: render + allocate refs (may mutate hook).
    pairs
        .into_iter()
        .map(|(name, value)| {
            let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
            let var_ref = value_ref(vm, hook, value);
            Variable {
                name,
                value: cstr(s),
                var_ref,
            }
        })
        .collect()
}

/// Module-level variables for the module bound to `frame_index`.
/// Two-pass: gather `(name, value_u64)` pairs (pure C reads), then render +
/// allocate refs (may mutate `hook`).
pub(super) fn module_of(
    vm: *mut WrenVM,
    fiber: *mut ObjFiber,
    hook: &mut DebugHook,
    frame_index: i32,
) -> Vec<Variable> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    if frame_index < 0 || frame_index >= count {
        return Vec::new();
    }
    let raw = count - 1 - frame_index;
    let n = unsafe { ffi::shimDebugModuleVarCount(fiber, raw) };
    // Pass 1: gather (name, value_u64) from pure C reads.
    let pairs: Vec<(String, u64)> = (0..n)
        .map(|i| {
            let name = unsafe { ffi::shimDebugModuleVarName(fiber, raw, i) };
            let value = unsafe { ffi::shimDebugModuleVarValue(fiber, raw, i) };
            (cstr(name), value)
        })
        .collect();
    // Pass 2: render + allocate refs (may mutate hook).
    pairs
        .into_iter()
        .map(|(name, value)| {
            let s = unsafe { ffi::shimDebugRenderValue(vm, value) };
            let var_ref = value_ref(vm, hook, value);
            Variable {
                name,
                value: cstr(s),
                var_ref,
            }
        })
        .collect()
}

/// Copy a C string pointer into an owned `String`. Returns `""` on null.
pub(super) fn cstr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Snapshot all frames of `fiber`, top frame first. Must run on the VM thread.
pub(super) fn collect_frames(fiber: *mut ObjFiber) -> Vec<FrameInfo> {
    let count = unsafe { ffi::shimDebugFrameCount(fiber) };
    (0..count)
        .rev()
        .map(|i| {
            let line = unsafe { ffi::shimDebugFrameLine(fiber, i) };
            let name_ptr = unsafe { ffi::shimDebugFrameName(fiber, i) };
            let name = if name_ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            let module = cstr(unsafe { ffi::shimDebugFrameModule(fiber, i) });
            FrameInfo {
                name,
                line,
                module,
                id: 0,
            }
        })
        .collect()
}
