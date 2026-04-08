//! Heap-allocated object types.
//!
//! These types define the Rust-side representation of Wren objects.
//! Runtime behaviour is handled by the C VM; the Rust side only
//! uses these during compilation.

mod function;

pub use function::{ObjFunction, UpvalueCapture};

use core::fmt;

/// Type alias for a boxed foreign method closure.
pub type ForeignMethodClosure =
    std::rc::Rc<dyn Fn(&dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()>>;

/// Foreign method — either a plain function pointer or a capturing closure.
///
/// Foreign methods receive an immutable reference to the VM.
/// They access arguments and return values through the slot API.
/// Slot 0 is the receiver, slots 1+ are arguments.
/// The return value should be placed in slot 0.
///
/// Most foreign methods are plain function pointers (zero-cost to clone).
/// Use the `Closure` variant only when the method must capture state
/// (e.g. C-API bridge closures).
pub enum ForeignMethodFn {
    /// Plain function pointer — zero-cost clone, the common case.
    Plain(fn(&dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()>),
    /// Capturing closure — `Rc::clone` on copy, used for C-API bridging or
    /// other cases where the method captures external state.
    Closure(ForeignMethodClosure),
}

impl ForeignMethodFn {
    /// Invoke the foreign method.
    #[inline]
    pub fn call(&self, vm: &dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()> {
        match self {
            ForeignMethodFn::Plain(f) => f(vm),
            ForeignMethodFn::Closure(f) => f(vm),
        }
    }
}

impl Clone for ForeignMethodFn {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            ForeignMethodFn::Plain(f) => ForeignMethodFn::Plain(*f),
            ForeignMethodFn::Closure(f) => ForeignMethodFn::Closure(f.clone()),
        }
    }
}

impl From<fn(&dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()>>
    for ForeignMethodFn
{
    fn from(f: fn(&dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()>) -> Self {
        ForeignMethodFn::Plain(f)
    }
}

impl fmt::Debug for ForeignMethodFn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ForeignMethodFn::Plain(ptr) => {
                write!(f, "ForeignMethodFn::Plain({:p})", *ptr as *const ())
            }
            ForeignMethodFn::Closure(_) => write!(f, "ForeignMethodFn::Closure(...)"),
        }
    }
}

/// Foreign class finalizer function pointer
///
/// Called when a foreign object is garbage collected.
/// Receives a pointer to the foreign data for cleanup.
///
/// Note: Uses Rc for shared ownership.
pub type FinalizerFn = std::rc::Rc<dyn Fn(*mut u8)>;
