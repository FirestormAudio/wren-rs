//! Lets the debugger look at programs in the C VM. The VM calls hooks before each
//! instruction and at each error, which find the debugger of their thread.

use std::cell::RefCell;
use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_uchar};

use super::super::ffi::{self, ObjFiber, WrenVM};
use super::super::opcodes::{CODE_LOOP, CODE_POP};
use super::hook::DebugHook;
use super::info::{self, class_fields, FunctionInfo, DEBUG_INFO};
use super::program::{render_primitive, NewLine, Program, Resume, ValueKind};
use super::session::FrameInfo;

thread_local! {
    static ATTACHED: RefCell<Option<Attached>> = const { RefCell::new(None) };
}

struct Attached {
    hook: DebugHook,
    step: Option<Step>,
    /// Where the program was before the instruction.
    last: Option<Place>,
}

/// The part of a step that is left.
#[derive(Clone, Copy)]
enum Step {
    Any,
    /// To a line where at most this many functions run.
    MaxDepth(usize),
}

#[derive(Clone, Copy, PartialEq)]
struct Place {
    fiber: *mut ObjFiber,
    depth: c_int,
    line: Line,
}

/// The line that a function ran last.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    /// The function was just called.
    None,
    /// The next iteration of a loop starts. It counts as another line, even if it is
    /// the same one.
    Loop,
    At(c_int),
}

/// True iff a debugger is attached on the current thread. The compiler only
/// records debug info for locals and classes while it is.
pub(crate) fn is_attached() -> bool {
    ATTACHED.with(|attached| attached.borrow().is_some())
}

/// Install `hook` on the current thread and register the global trampoline.
///
/// The trampoline is process-global and is never uninstalled at the C level;
/// behavior is gated entirely on thread-local state, so reinstalling the same
/// trampoline from many threads is safe.
pub fn install(hook: DebugHook) {
    let attached = Attached {
        hook,
        step: None,
        last: None,
    };
    ATTACHED.with(|it| *it.borrow_mut() = Some(attached));
    unsafe {
        // `wrenDebugHook` is a single C global written here from each attaching
        // thread. The writes race, but every write stores the identical pointer
        // value, and a racing reader sees either NULL or this trampoline (which
        // no-ops unless the reading thread has its own debugger) — so the race
        // is benign. Only ever active under `--features debug`.
        ffi::shimSetDebugHook(Some(line_trampoline));
        ffi::shimSetDebugErrorHook(Some(error_trampoline));
    }
}

/// Clear the current thread's hook and signal termination to the controller.
pub fn uninstall() {
    // Dropping it tells the controller.
    ATTACHED.with(|it| it.borrow_mut().take());
    info::clear();
}

extern "C" fn line_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber, ip: *mut c_uchar) {
    ATTACHED.with(|attached| {
        let mut attached = attached.borrow_mut();
        let Some(attached) = attached.as_mut() else {
            return;
        };
        let depth = unsafe { ffi::shimDebugFrameCount(fiber) };
        if attached.hook.is_detached() || depth == 0 {
            return;
        }
        let frame = CFrame {
            fiber,
            index: depth - 1,
        };
        let offset = unsafe { ffi::shimDebugFrameIp(fiber, frame.index) };
        let before = match attached.last {
            Some(last) if last.fiber == fiber && last.depth == depth && offset > 0 => last.line,
            _ if offset == 0 => Line::None,
            _ => Line::At(frame.line_at(offset - 1)),
        };
        let line = frame.line_at(offset);
        let instruction = unsafe { *ip };
        let mut place = |line| attached.last = Some(Place { fiber, depth, line });
        if instruction == CODE_LOOP {
            // The jump back belongs to the iteration that starts after it.
            place(Line::Loop);
            return;
        }
        // At the end of a block, variables are removed. That is not worth a stop.
        if line <= 0 || before == Line::At(line) || instruction == CODE_POP {
            place(before);
            return;
        }
        place(Line::At(line));
        let module = frame.module();
        if module.is_empty() {
            return;
        }

        let program = CProgram {
            vm,
            fiber,
            is_failing: false,
        };
        let name = frame.name();
        let stepped = match attached.step {
            None => false,
            Some(Step::Any) => true,
            Some(Step::MaxDepth(depth)) => program.depth() <= depth,
        };
        let at = NewLine {
            module: &module,
            line,
            entered: (before == Line::None).then_some(&*name),
            stepped,
        };
        if let Some(resume) = attached.hook.line(&program, at) {
            attached.step = match resume {
                Resume::Continue => None,
                Resume::StepIn => Some(Step::Any),
                Resume::StepOver => Some(Step::MaxDepth(program.depth())),
                Resume::StepOut => Some(Step::MaxDepth(program.depth() - 1)),
            };
        }
    });
}

/// Called at a runtime error, before the fiber unwinds. The other trampoline has
/// already returned by the time an instruction fails, so the borrows never nest.
extern "C" fn error_trampoline(vm: *mut WrenVM, fiber: *mut ObjFiber) {
    ATTACHED.with(|attached| {
        let mut attached = attached.borrow_mut();
        let Some(attached) = attached.as_mut() else {
            return;
        };
        let program = CProgram {
            vm,
            fiber,
            is_failing: true,
        };
        let is_caught = unsafe { ffi::shimDebugFiberErrorIsCaught(fiber) } != 0;
        if attached.hook.error(&program, is_caught).is_some() {
            attached.step = None;
        }
    });
}

/// The program that a hook was called for.
struct CProgram {
    vm: *mut WrenVM,
    /// The fiber that runs.
    fiber: *mut ObjFiber,
    is_failing: bool,
}

/// A frame of a fiber, counted from the outermost one.
#[derive(Clone, Copy)]
pub(super) struct CFrame {
    fiber: *mut ObjFiber,
    index: c_int,
}

impl CFrame {
    fn line_at(self, offset: c_int) -> c_int {
        unsafe { ffi::shimDebugFrameLineAt(self.fiber, self.index, offset) }
    }

    fn name(self) -> String {
        text(unsafe { ffi::shimDebugFrameName(self.fiber, self.index) })
    }

    /// Empty for the core module.
    fn module(self) -> String {
        text(unsafe { ffi::shimDebugFrameModule(self.fiber, self.index) })
    }

    fn slot(self, slot: c_int) -> u64 {
        unsafe { ffi::shimDebugSlotValue(self.fiber, self.index, slot) }
    }

    /// Calls `read` with what the compiler recorded about the function.
    fn with_info<T>(self, read: impl FnOnce(&FunctionInfo) -> T) -> Option<T> {
        let function = unsafe { ffi::shimDebugFrameFn(self.fiber, self.index) } as usize;
        DEBUG_INFO.with(|infos| infos.borrow().get(&function).map(read))
    }

    /// The names and values of the variables of outer functions, and `this`.
    fn upvalues(self) -> Vec<(String, u64)> {
        let value = |index| unsafe { ffi::shimDebugUpvalue(self.fiber, self.index, index) };
        let upvalues = self.with_info(|info| {
            let names = info.upvalues.iter().cloned();
            names
                .zip(0..)
                .map(|(name, index)| (name, value(index)))
                .collect()
        });
        upvalues.unwrap_or_default()
    }
}

impl CProgram {
    /// The offset of the instruction that runs. The other functions wait for a call,
    /// and continue after it.
    fn offset(&self, frame: CFrame) -> c_int {
        let offset = unsafe { ffi::shimDebugFrameIp(frame.fiber, frame.index) };
        let top = unsafe { ffi::shimDebugFrameCount(self.fiber) } - 1;
        if frame.fiber == self.fiber && frame.index == top && !self.is_failing {
            offset
        } else {
            (offset - 1).max(0)
        }
    }

    /// How many functions run.
    fn depth(&self) -> usize {
        let fibers = self.fibers().into_iter();
        let counts = fibers.map(|fiber| unsafe { ffi::shimDebugFrameCount(fiber) } as usize);
        counts.sum()
    }
}

impl Program for CProgram {
    type Fiber = *mut ObjFiber;
    type Frame = CFrame;
    type Value = u64;

    fn fibers(&self) -> Vec<*mut ObjFiber> {
        // Fibers that transfer to each other can form a circle.
        const MAX: usize = 1000;
        let caller = |&fiber: &*mut ObjFiber| Some(unsafe { ffi::shimDebugFiberCaller(fiber) });
        std::iter::successors(Some(self.fiber), caller)
            .take_while(|fiber| !fiber.is_null())
            .take(MAX)
            .collect()
    }

    fn frames(&self, fiber: *mut ObjFiber) -> Vec<(CFrame, FrameInfo)> {
        let count = unsafe { ffi::shimDebugFrameCount(fiber) };
        let frames = (0..count).rev().map(|index| {
            let frame = CFrame { fiber, index };
            let info = FrameInfo {
                name: frame.name(),
                line: frame.line_at(self.offset(frame)),
                module: frame.module(),
                id: 0,
            };
            (frame, info)
        });
        frames.filter(|(_, info)| !info.module.is_empty()).collect()
    }

    fn top_frame(&self) -> CFrame {
        CFrame {
            fiber: self.fiber,
            index: unsafe { ffi::shimDebugFrameCount(self.fiber) } - 1,
        }
    }

    fn locals(&self, frame: CFrame) -> Vec<(String, u64)> {
        let offset = self.offset(frame) as u32;
        let locals = frame.with_info(|info| {
            let locals = info.locals.iter();
            locals
                .filter(|local| (local.start..local.end).contains(&offset))
                .map(|local| (local.name.clone(), frame.slot(local.slot.into())))
                .collect::<Vec<_>>()
        });
        let mut locals = locals.unwrap_or_default();
        let upvalues = frame.upvalues().into_iter();
        locals.extend(upvalues.filter(|(name, _)| name != "this"));
        locals
    }

    fn module_variables(&self, frame: CFrame) -> Vec<(String, u64)> {
        let CFrame { fiber, index } = frame;
        let count = unsafe { ffi::shimDebugModuleVarCount(fiber, index) };
        let variables = (0..count).map(|variable| unsafe {
            (
                text(ffi::shimDebugModuleVarName(fiber, index, variable)),
                ffi::shimDebugModuleVarValue(fiber, index, variable),
            )
        });
        variables.collect()
    }

    fn receiver(&self, frame: CFrame) -> u64 {
        let upvalues = frame.upvalues().into_iter();
        let mut this = upvalues.filter(|(name, _)| name == "this");
        this.next()
            .map_or_else(|| frame.slot(0), |(_, value)| value)
    }

    fn error(&self) -> Option<u64> {
        self.is_failing
            .then(|| unsafe { ffi::shimDebugFiberError(self.fiber) })
    }

    fn kind(&self, value: u64) -> ValueKind {
        unsafe {
            if ffi::shimDebugValueIsNull(value) != 0 {
                ValueKind::Null
            } else if ffi::shimDebugValueIsNum(value) != 0 {
                ValueKind::Num(ffi::shimDebugValueAsNum(value))
            } else if ffi::shimDebugValueIsBool(value) != 0 {
                ValueKind::Bool(ffi::shimDebugValueAsBool(value) != 0)
            } else if ffi::shimDebugValueIsString(value) != 0 {
                ValueKind::String(text(ffi::shimDebugValueAsCStr(value)))
            } else {
                match ffi::shimDebugValueKind(self.vm, value) {
                    1 => ValueKind::List(ffi::shimDebugListLen(value) as usize),
                    2 => ValueKind::Map(ffi::shimDebugMapCount(value) as usize),
                    3 => ValueKind::Instance(ffi::shimDebugInstanceFieldCount(value) as usize),
                    _ => ValueKind::Other,
                }
            }
        }
    }

    fn children(&self, value: u64) -> Vec<(String, u64)> {
        match self.kind(value) {
            ValueKind::List(count) => {
                let element = |index| unsafe { ffi::shimDebugListAt(value, index) };
                (0..count as c_int)
                    .map(|index| (format!("[{index}]"), element(index)))
                    .collect()
            }
            ValueKind::Map(_) => {
                let capacity = unsafe { ffi::shimDebugMapCapacity(value) };
                let entries = (0..capacity)
                    .filter(|&entry| unsafe { ffi::shimDebugMapEntryInUse(value, entry) } != 0);
                let entries = entries.map(|entry| unsafe {
                    let key = ffi::shimDebugMapEntryKey(value, entry);
                    (self.render(key), ffi::shimDebugMapEntryValue(value, entry))
                });
                entries.collect()
            }
            ValueKind::Instance(count) => {
                let class = text(unsafe { ffi::shimDebugInstanceClassName(self.vm, value) });
                let names = class_fields(&class).unwrap_or_default();
                // The fields of superclasses come first, and `names` lacks them.
                let inherited = count.saturating_sub(names.len());
                let fields = (0..count).map(|index| {
                    let name = index
                        .checked_sub(inherited)
                        .and_then(|own| names.get(own).cloned());
                    let field = unsafe { ffi::shimDebugInstanceFieldAt(value, index as c_int) };
                    (name.unwrap_or_else(|| format!("field {index}")), field)
                });
                fields.collect()
            }
            _ => Vec::new(),
        }
    }

    fn render(&self, value: u64) -> String {
        render_primitive(&self.kind(value))
            .unwrap_or_else(|| text(unsafe { ffi::shimDebugRenderValue(self.vm, value) }))
    }
}

/// Copy a C string pointer into an owned `String`. Returns `""` on null.
fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
