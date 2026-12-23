//! Foreign methods and finalizers.

pub use wren_compiler::{ObjFunction, UpvalueCapture};

use core::fmt;

use crate::foreign::binding::TypedMethod;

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
    /// A method from the macros in `wren-macros`.
    Typed(TypedMethod),
}

impl ForeignMethodFn {
    /// Invoke the foreign method.
    #[inline]
    pub fn call(&self, vm: &dyn crate::foreign::WrenSlotApi) -> crate::error::WrenResult<()> {
        match self {
            ForeignMethodFn::Plain(f) => f(vm),
            ForeignMethodFn::Closure(f) => f(vm),
            ForeignMethodFn::Typed(method) => method.call(vm),
        }
    }
}

impl Clone for ForeignMethodFn {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            ForeignMethodFn::Plain(f) => ForeignMethodFn::Plain(*f),
            ForeignMethodFn::Closure(f) => ForeignMethodFn::Closure(f.clone()),
            ForeignMethodFn::Typed(method) => ForeignMethodFn::Typed(*method),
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
            ForeignMethodFn::Typed(method) => {
                write!(f, "ForeignMethodFn::Typed({:p})", method.address())
            }
        }
    }
}

/// Called with the data of a foreign object when it is garbage collected.
///
/// It must not use the VM. A panic in it aborts the process.
pub type FinalizerFn = unsafe extern "C" fn(*mut std::ffi::c_void);
