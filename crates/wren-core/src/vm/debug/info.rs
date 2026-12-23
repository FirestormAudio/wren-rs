//! Names that the compiler records for the debugger, because the compiled code
//! does not have them.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::compiler::types::{DebugClass, DebugLocal};

thread_local! {
    pub(super) static DEBUG_INFO: RefCell<HashMap<usize, Vec<DebugLocal>>> =
        RefCell::new(HashMap::new());
    pub(super) static CLASS_FIELDS: RefCell<HashMap<String, Vec<String>>> =
        RefCell::new(HashMap::new());
}

/// Register a function's (byte-offset) local debug info, keyed by its C `ObjFn*`.
pub(crate) fn register_debug_info(fn_ptr: usize, locals: Vec<DebugLocal>) {
    DEBUG_INFO.with(|d| {
        d.borrow_mut().insert(fn_ptr, locals);
    });
}

/// Register class field-name debug info (keyed by class name).
pub(crate) fn register_class_fields(classes: Vec<DebugClass>) {
    CLASS_FIELDS.with(|c| {
        let mut map = c.borrow_mut();
        for class in classes {
            map.insert(class.name, class.fields);
        }
    });
}

/// Field names for a class, if registered.
pub(super) fn class_fields(name: &str) -> Option<Vec<String>> {
    CLASS_FIELDS.with(|c| c.borrow().get(name).cloned())
}

/// Forget everything. Functions are identified by their address, which another
/// VM on the same thread could use again.
pub(super) fn clear() {
    DEBUG_INFO.with(|info| info.borrow_mut().clear());
    CLASS_FIELDS.with(|fields| fields.borrow_mut().clear());
}
