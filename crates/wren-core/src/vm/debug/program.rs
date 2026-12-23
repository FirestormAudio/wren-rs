//! What the debugger needs from a VM. The rest of it works with any.

use super::session::FrameInfo;

/// A program that waits for the debugger.
pub trait Program {
    /// Identifies a fiber until the program continues.
    type Fiber: Copy;
    /// Identifies a call of a function.
    type Frame: Copy;
    /// A Wren value.
    type Value: Copy;

    /// The fiber that runs, the one that waits for it, and so on.
    fn fibers(&self) -> Vec<Self::Fiber>;

    /// The functions that run in a fiber, innermost first. Leaves out those of the
    /// built-in classes.
    fn frames(&self, fiber: Self::Fiber) -> Vec<(Self::Frame, FrameInfo)>;

    /// The function that runs.
    fn top_frame(&self) -> Self::Frame;

    /// The names and values of the local variables that exist, including those of
    /// outer functions that this one uses. If two have the same name, the first one
    /// hides the other.
    fn locals(&self, frame: Self::Frame) -> Vec<(String, Self::Value)>;

    /// The names and values of the variables of the frame's module.
    fn module_variables(&self, frame: Self::Frame) -> Vec<(String, Self::Value)>;

    /// What `this` is.
    fn receiver(&self, frame: Self::Frame) -> Self::Value;

    /// The error that is raised, if the program waits because of one.
    fn error(&self) -> Option<Self::Value>;

    /// What kind of value this is.
    fn kind(&self, value: Self::Value) -> ValueKind;

    /// The elements of a list as `[0]`, `[1]` and so on, the entries of a map by
    /// their rendered keys, or the fields of an object. Empty for other values.
    fn children(&self, value: Self::Value) -> Vec<(String, Self::Value)>;

    /// A short text that shows the value.
    fn render(&self, value: Self::Value) -> String;
}

/// A value, as far as the debugger can calculate with it.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueKind {
    /// `null`
    Null,
    /// `true` or `false`
    Bool(bool),
    /// A number
    Num(f64),
    /// A string
    String(String),
    /// A list with this many elements
    List(usize),
    /// A map with this many entries
    Map(usize),
    /// An object with this many fields
    Instance(usize),
    /// Anything else
    Other,
}

/// The line that is about to run.
#[derive(Clone, Copy, Debug)]
pub struct NewLine<'a> {
    /// The name of its module.
    pub module: &'a str,
    /// The 1-based number of the line.
    pub line: i32,
    /// The signature of the function, if it was just called.
    pub entered: Option<&'a str>,
    /// The step that the debugger last asked for ends here.
    pub stepped: bool,
}

/// How the program continues after a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    /// To the next breakpoint.
    Continue,
    /// To the next line.
    StepIn,
    /// To the next line that is not in a function called from here.
    StepOver,
    /// To the next line after this function returned.
    StepOut,
}

/// Shows a primitive value like the VMs do.
pub fn render_primitive(kind: &ValueKind) -> Option<String> {
    match kind {
        ValueKind::Null => Some("null".into()),
        ValueKind::Bool(value) => Some(value.to_string()),
        ValueKind::Num(value) => Some(super::eval::format_wren_num(*value)),
        ValueKind::String(value) => Some(format!("\"{value}\"")),
        _ => None,
    }
}
