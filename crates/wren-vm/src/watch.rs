//! What the second instance of the interpreter loop does: it counts for the budget,
//! and tells the debugger about lines. It only runs while there is one of these.
//!
//! Without the features for them, the functions here do nothing.

#[cfg(feature = "budget")]
use core::cell::Cell;
#[cfg(any(feature = "budget", feature = "debugger"))]
use core::mem::take;

use crate::interpreter::{execute as execute_loop, Frame};
use crate::vm::{Raised, Vm};

/// Stands for the line before the first one of a function. No source code has that
/// many lines, and 0 stands for code that is not from the source.
pub(crate) const NO_LINE_YET: u32 = u32::MAX;

#[cfg(any(feature = "budget", feature = "debugger"))]
#[derive(Default)]
pub(crate) struct Watch {
    /// How many calls and iterations are left.
    #[cfg(feature = "budget")]
    budget: Cell<Option<u64>>,
    /// The work since the last call that was counted for it.
    #[cfg(feature = "budget")]
    work: Cell<usize>,
    #[cfg(feature = "debugger")]
    pub(crate) debugging: crate::debugger::Debugging,
    /// Whether the loop that runs is the second instance.
    is_second: bool,
    /// Whether that loop ended only for the other one to continue.
    is_switching: bool,
}

/// Run the code from `next` on, until a fiber fails or none is left to run.
#[cfg(any(feature = "budget", feature = "debugger"))]
pub(crate) fn execute(vm: &mut Vm, mut next: Frame) -> Result<(), Frame> {
    let outer = vm.host.watch.is_second;
    let result = loop {
        vm.host.watch.is_second = vm.is_watched();
        let result = if vm.is_watched() {
            execute_loop::<true>(vm, next)
        } else {
            execute_loop::<false>(vm, next)
        };
        match result {
            Err(here) if take(&mut vm.host.watch.is_switching) => next = here,
            _ => break result,
        }
    };
    vm.host.watch.is_second = outer;
    result
}

#[cfg(not(any(feature = "budget", feature = "debugger")))]
pub(crate) fn execute(vm: &mut Vm, next: Frame) -> Result<(), Frame> {
    execute_loop::<false>(vm, next)
}

impl Vm {
    /// Whether the second instance of the loop has to run.
    #[cfg(any(feature = "budget", feature = "debugger"))]
    #[inline(always)]
    pub(crate) fn is_watched(&self) -> bool {
        #[cfg(feature = "budget")]
        if self.host.watch.budget.get().is_some() {
            return true;
        }
        self.is_debugged()
    }

    /// A foreign method can set a budget, or attach a debugger. Then end the loop like
    /// after an error, so that [`execute`] can go on with the other one.
    pub(crate) fn check_loop(&mut self) -> Result<(), Raised> {
        #[cfg(any(feature = "budget", feature = "debugger"))]
        if self.is_watched() != self.host.watch.is_second {
            self.host.watch.is_switching = true;
            return Err(Raised);
        }
        Ok(())
    }

    /// Count a call or an iteration of a loop. An error if there is no budget left.
    #[inline(always)]
    pub(crate) fn spend_call(&mut self) -> Result<(), Raised> {
        #[cfg(feature = "budget")]
        if let Some(left) = self.host.watch.budget.get() {
            let Some(left) = left.checked_sub(1) else {
                return self.raise("Out of budget.");
            };
            self.host.watch.budget.set(Some(left));
        }
        Ok(())
    }

    /// Count work that takes about as long as copying this many bytes. For what takes
    /// longer, the number is larger.
    #[inline(always)]
    pub(crate) fn spend_work(&self, _bytes: usize) {
        #[cfg(feature = "budget")]
        // Less takes no longer than the instruction itself.
        if _bytes >= 32 {
            let Watch { budget, work, .. } = &self.host.watch;
            let sum = work.get().saturating_add(_bytes);
            work.set(sum % WORK_PER_CALL);
            if sum >= WORK_PER_CALL {
                let calls = (sum / WORK_PER_CALL) as u64;
                budget.set(budget.get().map(|left| left.saturating_sub(calls)));
            }
        }
    }

    /// What is left of the budget, for [`Self::undo_work`].
    #[inline(always)]
    pub(crate) fn budget_before_work(&self) -> Option<u64> {
        #[cfg(feature = "budget")]
        return self.budget();
        #[cfg(not(feature = "budget"))]
        None
    }

    /// Don't count the work of a built-in method that runs again after collecting
    /// garbage.
    #[cold]
    pub(crate) fn undo_work(&self, _before: Option<u64>) {
        #[cfg(feature = "budget")]
        if self.heap.has_shortage() {
            self.host.watch.budget.set(_before);
        }
    }

    /// Whether a debugger is attached.
    #[inline(always)]
    pub(crate) fn is_debugged(&self) -> bool {
        #[cfg(feature = "debugger")]
        return self.host.watch.debugging.is_attached();
        #[cfg(not(feature = "debugger"))]
        false
    }
}

#[cfg(feature = "budget")]
const WORK_PER_CALL: usize = 256;

#[cfg(feature = "budget")]
impl Vm {
    /// Limit how long scripts can run from now on: to this many iterations of loops
    /// and calls. After that, each of them raises the error `Out of budget.` A script
    /// that catches it fails again, until there is a new budget. `None` is no limit.
    ///
    /// Calls are those of functions, of methods that are not built in or that switch
    /// to another fiber, and those from Rust, such as [`Vm::interpret`].
    ///
    /// What can take longer than a few calls counts as several, or as one now and then:
    /// built-in methods that go through much data, defining classes and methods,
    /// compiling code, collecting garbage, and long code without loops and calls. The
    /// unit is what takes about as long as copying 256 bytes, which are 32 elements of
    /// a list or 16 entries of a map. Those numbers may change, and garbage collection
    /// depends on the settings for the heap, so leave some room.
    ///
    /// ```
    /// use wren_vm::{Config, Vm};
    ///
    /// let mut vm = Vm::new(Config::default());
    /// vm.set_budget(Some(1000));
    /// let error = vm.interpret("main", "while (true) {}").unwrap_err();
    /// assert_eq!(error.to_string(), "Out of budget.\n[main line 1] in (script)");
    /// ```
    pub fn set_budget(&mut self, calls: Option<u64>) {
        self.host.watch.budget.set(calls);
    }

    /// What is left of the budget. `None` if there is no limit.
    pub fn budget(&self) -> Option<u64> {
        self.host.watch.budget.get()
    }
}

/// Stands in for the functions in [`crate::debugger`].
#[cfg(not(feature = "debugger"))]
mod no_debugger {
    use super::{Frame, Raised, Vm};
    use crate::bytecode::Word;
    use crate::heap::Closure;
    use crate::value::Id;

    impl Vm {
        #[inline(always)]
        pub(crate) fn line_before(&mut self, _: Id<Closure>, _: usize) -> u32 {
            0
        }

        #[inline(always)]
        pub(crate) fn repeat(&mut self) {}

        #[inline(always)]
        pub(crate) fn is_new_line(&self, _: Word, _: usize) -> bool {
            false
        }

        pub(crate) fn debug_line(&mut self, _: Frame, _: u32) -> Result<(), Raised> {
            Ok(())
        }

        #[inline(always)]
        pub(crate) fn debug_error(&mut self) {}
    }
}
