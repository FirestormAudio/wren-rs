//! What the controller can look at while the program is stopped.

use super::program::{Program, ValueKind};
use super::session::{FrameInfo, Scope, ThreadInfo, Variable};

/// What a variablesReference stands for.
enum RefTarget<P: Program> {
    Locals(P::Frame),
    Module(P::Frame),
    Object(P::Value),
}

/// A stop of the program. The ids that it gives to the controller are only valid
/// until the program continues.
pub(super) struct Stop<'a, P: Program> {
    pub(super) program: &'a P,
    /// The thread id of a fiber is its index + 1.
    fibers: Vec<P::Fiber>,
    /// The index is the frame id.
    frames: Vec<P::Frame>,
    /// A variablesReference is an index + 1.
    refs: Vec<RefTarget<P>>,
}

impl<'a, P: Program> Stop<'a, P> {
    pub(super) fn new(program: &'a P) -> Self {
        Self {
            program,
            fibers: program.fibers(),
            frames: Vec::new(),
            refs: Vec::new(),
        }
    }

    pub(super) fn threads(&self) -> Vec<ThreadInfo> {
        // A lone fiber is the main one.
        let name = |id| match self.fibers.len() {
            1 => "main".to_string(),
            _ => format!("fiber {id}"),
        };
        let ids = 1..=self.fibers.len();
        let info = |id| ThreadInfo {
            id: id as i64,
            name: name(id),
        };
        ids.map(info).collect()
    }

    pub(super) fn stack_trace(&mut self, thread_id: i64) -> Vec<FrameInfo> {
        let Some(&fiber) = from_id(&self.fibers, thread_id - 1) else {
            return Vec::new();
        };
        let mut infos = Vec::new();
        for (frame, info) in self.program.frames(fiber) {
            let id = self.frames.len() as i64;
            self.frames.push(frame);
            infos.push(FrameInfo { id, ..info });
        }
        infos
    }

    /// The frame with an id that [`Self::stack_trace`] returned.
    pub(super) fn frame(&self, frame_id: i64) -> Option<P::Frame> {
        from_id(&self.frames, frame_id).copied()
    }

    pub(super) fn scopes(&mut self, frame_id: i64) -> Vec<Scope> {
        let Some(frame) = self.frame(frame_id) else {
            return Vec::new();
        };
        let mut scope = |name: &str, target| Scope {
            name: name.into(),
            var_ref: self.add_ref(target),
        };
        vec![
            scope("Locals", RefTarget::Locals(frame)),
            scope("Module", RefTarget::Module(frame)),
        ]
    }

    pub(super) fn variables(&mut self, var_ref: i64) -> Vec<Variable> {
        let variables = match from_id(&self.refs, var_ref - 1) {
            Some(&RefTarget::Locals(frame)) => self.program.locals(frame),
            Some(&RefTarget::Module(frame)) => self.program.module_variables(frame),
            Some(&RefTarget::Object(value)) => self.program.children(value),
            None => Vec::new(),
        };
        let variables = variables.into_iter().map(|(name, value)| Variable {
            name,
            value: self.program.render(value),
            var_ref: self.value_ref(value),
        });
        variables.collect()
    }

    /// The variablesReference of a value, or 0 if there is nothing in it.
    pub(super) fn value_ref(&mut self, value: P::Value) -> i64 {
        match self.program.kind(value) {
            ValueKind::List(1..) | ValueKind::Map(1..) | ValueKind::Instance(1..) => {
                self.add_ref(RefTarget::Object(value))
            }
            _ => 0,
        }
    }

    fn add_ref(&mut self, target: RefTarget<P>) -> i64 {
        self.refs.push(target);
        self.refs.len() as i64
    }
}

fn from_id<T>(items: &[T], index: i64) -> Option<&T> {
    items.get(usize::try_from(index).ok()?)
}
