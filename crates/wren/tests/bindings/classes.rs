//! Foreign classes with every kind of parameter and result. This does not use
//! anything that only one of the VMs has.

use wren::prelude::*;

/// Returns its arguments.
#[derive(Default, WrenForeign)]
pub struct Echo;

#[wren_methods]
impl Echo {
    #[wren(static)]
    fn f64(x: f64) -> f64 {
        x
    }
    #[wren(static)]
    fn f32(x: f32) -> f32 {
        x
    }
    #[wren(static)]
    fn u8(x: u8) -> u8 {
        x
    }
    #[wren(static)]
    fn u16(x: u16) -> u16 {
        x
    }
    #[wren(static)]
    fn u32(x: u32) -> u32 {
        x
    }
    #[wren(static)]
    fn u64(x: u64) -> u64 {
        x
    }
    #[wren(static)]
    fn usize(x: usize) -> usize {
        x
    }
    #[wren(static)]
    fn i8(x: i8) -> i8 {
        x
    }
    #[wren(static)]
    fn i16(x: i16) -> i16 {
        x
    }
    #[wren(static)]
    fn i32(x: i32) -> i32 {
        x
    }
    #[wren(static)]
    fn i64(x: i64) -> i64 {
        x
    }
    #[wren(static)]
    fn isize(x: isize) -> isize {
        x
    }
    #[wren(static)]
    fn bool(x: bool) -> bool {
        x
    }
    #[wren(static)]
    fn string(x: String) -> String {
        x
    }
    #[wren(static)]
    fn text<'a>(x: &'a str, _other: &str) -> &'a str {
        x
    }
    #[wren(static)]
    fn bytes(x: &[u8]) -> &[u8] {
        x
    }
    #[wren(static)]
    fn length(x: &[u8]) -> usize {
        x.len()
    }
    #[wren(static)]
    fn option(x: Option<u8>) -> Option<u8> {
        x
    }
    #[wren(static)]
    fn list(x: Vec<Option<String>>) -> Vec<Option<String>> {
        x
    }
    #[wren(static)]
    fn tuple(x: (f64, String, Vec<(bool, u8)>)) -> (f64, String, Vec<(bool, u8)>) {
        x
    }
    #[wren(static)]
    fn handle(x: Handle) -> Handle {
        x
    }
    #[wren(static)]
    fn function(x: Function) -> Function {
        x
    }
    #[wren(static)]
    fn elements(x: List<'_>) -> Vec<Handle> {
        x.iter().filter_map(Value::get).collect()
    }
    #[wren(static)]
    fn count(x: List<'_>) -> (usize, bool) {
        (x.len(), x.is_empty() || x.get(0).is_some())
    }
    #[wren(static)]
    fn entry(x: Map<'_>, key: &str) -> Option<Handle> {
        x.get(key)?.get()
    }
    #[wren(static)]
    fn entries(x: Map<'_>) -> (usize, bool, Vec<(Handle, Handle)>) {
        let entries = x.iter().filter_map(|(k, v)| Some((k.get()?, v.get()?)));
        (x.len(), x.is_empty(), entries.collect())
    }
    #[wren(static)]
    fn array() -> [u8; 3] {
        [1, 2, 3]
    }
    #[wren(static)]
    fn nothing() -> Result<(), String> {
        Ok(())
    }
    #[wren(static)]
    fn map() -> Scores {
        Scores(vec![("a", 1), ("b", 2)])
    }
    #[wren(static)]
    #[allow(clippy::type_complexity)]
    fn many(a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8) -> Vec<u8> {
        vec![a, b, c, d, e, f, g, h]
    }
}

pub struct Scores(Vec<(&'static str, u8)>);

impl IntoWren for Scores {
    fn into_wren(self, out: Out<'_>) -> Result<(), Error> {
        out.map(self.0)
    }
}

/// Its objects are borrowed in all ways.
#[derive(Clone, Debug, WrenForeign)]
pub struct Counter {
    #[wren(getter)]
    pub value: f64,
    #[wren(getter, name = "label")]
    name: String,
}

#[wren_methods]
impl Counter {
    #[wren(constructor)]
    fn new(value: f64, name: &str) -> Result<Self, String> {
        if value < 0.0 {
            return Err(format!("{value} is negative"));
        }
        Ok(Self {
            value,
            name: name.into(),
        })
    }

    #[wren(getter)]
    fn name(&self) -> &str {
        &self.name
    }

    #[wren]
    fn rename(&mut self, name: &str) {
        self.name = name.into();
    }

    #[wren(name = "takeFrom")]
    fn take_from(&mut self, other: &mut Counter) {
        self.value += std::mem::take(&mut other.value);
    }

    #[wren]
    fn add(&mut self, other: &Self) {
        self.value += other.value;
    }

    #[wren(name = "addCopy")]
    fn add_copy(&mut self, other: Self) {
        self.value += other.value;
    }

    #[wren]
    fn sum(&self, other: &Counter, third: Option<Ref<'_, Counter>>) -> f64 {
        self.value + other.value + third.map_or(0.0, |third| third.value)
    }

    /// The result borrows, so the arguments are read in another way.
    #[wren]
    fn choose(&self, first: bool, _other: &Counter, _text: &str, _bytes: &[u8]) -> Option<&str> {
        first.then_some(&self.name)
    }

    #[wren(name = "chooseMut")]
    fn choose_mut(&mut self, other: &mut Counter) -> &str {
        other.value += 1.0;
        &self.name
    }

    /// The object must live until all strings are made.
    #[wren]
    fn words(&self) -> Vec<&str> {
        self.name.split(' ').collect()
    }

    #[wren]
    fn parts(&self) -> Vec<Self> {
        vec![self.clone(), self.clone()]
    }

    #[wren]
    fn fail(&mut self) -> Result<f64, &'static str> {
        Err("failed")
    }

    #[wren]
    fn panic(&mut self) {
        panic!("on purpose");
    }
}

/// Only Rust creates these, and they can't be cloned.
#[derive(WrenForeign)]
#[wren_class(no_constructor)]
pub struct Node {
    #[wren(getter)]
    pub id: u16,
}

#[wren_methods]
impl Node {
    #[wren(static)]
    fn make(id: u16) -> Self {
        Self { id }
    }

    #[wren(static)]
    fn pair() -> (Self, Self) {
        (Self { id: 1 }, Self { id: 2 })
    }

    #[wren(static)]
    fn describe(input: Input) -> String {
        match input {
            Input::Constant(value) => format!("constant {value}"),
            Input::Node(id) => format!("node {id}"),
        }
    }
}

pub enum Input {
    Constant(f32),
    Node(u16),
}

impl<'a> FromWren<'a> for Input {
    const EXPECTED: &'static str = "a number or Node";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if let Some(number) = value.get() {
            return Ok(Self::Constant(number));
        }
        if let Some(node) = value.get::<Ref<'_, Node>>() {
            return Ok(Self::Node(node.id));
        }
        Err(Mismatch::Type)
    }
}

/// A foreign object that keeps values of its VM.
#[derive(Default, WrenForeign)]
pub struct Timer {
    pub callback: Option<Function>,
    kept: Vec<Handle>,
}

#[wren_methods]
impl Timer {
    #[wren]
    fn start(&mut self, callback: Function) {
        self.callback = Some(callback);
    }

    #[wren]
    fn keep(&mut self, value: Handle) {
        self.kept.push(value);
    }

    #[wren(getter)]
    fn kept(&self) -> Vec<Handle> {
        self.kept.clone()
    }

    #[wren]
    fn stop(&mut self) {
        self.callback = None;
        self.kept.clear();
    }
}
