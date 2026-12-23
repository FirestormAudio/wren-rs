//! The examples of `docs/design/wren-vm-host-api.md`, with what they leave out.

#![cfg(feature = "macros")]
#![forbid(unsafe_code)]

extern crate wren_vm as wren;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wren::prelude::*;

/// The program's own data.
#[derive(Default)]
struct App {
    now: Cell<u64>,
    timers: RefCell<Vec<Option<Timer>>>,
    pool: RefCell<Vec<f32>>,
    commands: RefCell<Vec<(u8, u8)>>,
}

struct Timer {
    callback: Function,
    interval: u64,
    next: u64,
    stage: u32,
}

impl Timer {
    fn new(callback: Function, seconds: f64, now: u64) -> Self {
        let interval = (seconds * 1000.0) as u64;
        Self {
            callback,
            interval,
            next: now + interval,
            stage: 0,
        }
    }

    fn due(&mut self, now: u64) -> Option<(Function, u32)> {
        if now < self.next {
            return None;
        }
        self.stage += 1;
        self.next = now + self.interval;
        Some((self.callback.clone(), self.stage))
    }
}

#[derive(WrenForeign)]
struct Metro {
    index: usize,
}

#[wren_methods]
impl Metro {
    #[wren(constructor)]
    fn new(vm: &Vm) -> Result<Self, Error> {
        let mut timers = vm.state::<App>()?.timers.borrow_mut();
        timers.push(None);
        Ok(Self {
            index: timers.len() - 1,
        })
    }

    #[wren]
    fn start(&self, vm: &Vm, callback: Function, seconds: f64) -> Result<(), Error> {
        let app = vm.state::<App>()?;
        app.timers.borrow_mut()[self.index] = Some(Timer::new(callback, seconds, app.now.get()));
        Ok(())
    }

    #[wren]
    fn stop(&self, vm: &Vm) -> Result<(), Error> {
        vm.state::<App>()?.timers.borrow_mut()[self.index] = None;
        Ok(())
    }
}

fn tick(vm: &mut Vm, now: u64) -> Result<(), Error> {
    vm.state::<App>()?.now.set(now);
    let count = vm.state::<App>()?.timers.borrow().len();
    for index in 0..count {
        let due = vm.state::<App>()?.timers.borrow_mut()[index]
            .as_mut()
            .and_then(|timer| timer.due(now));
        if let Some((callback, stage)) = due {
            vm.call(&callback, (stage,))?;
        }
    }
    Ok(())
}

#[derive(WrenForeign, Default)]
struct Synth {
    last: Option<u8>,
    input: String,
}

#[derive(WrenForeign)]
#[wren_class(no_constructor)]
struct Node {
    id: u16,
}

#[derive(WrenForeign, Default)]
struct Bus {
    id: u16,
}

/// An argument of several types.
enum Input {
    Const(f32),
    Node(u16),
    Bus(u16),
}

impl<'a> FromWren<'a> for Input {
    const EXPECTED: &'static str = "a number, Node or Bus";

    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if let Some(number) = value.get::<f64>() {
            return Ok(Self::Const(number as f32));
        }
        if let Some(node) = value.get::<Ref<'_, Node>>() {
            return Ok(Self::Node(node.id));
        }
        if let Some(bus) = value.get::<Ref<'_, Bus>>() {
            return Ok(Self::Bus(bus.id));
        }
        Err(Mismatch::Type)
    }
}

#[wren_methods]
impl Synth {
    #[wren(name = "noteOn")]
    fn note_on(&mut self, vm: &Vm, note: u8, velocity: u8) -> Result<(), Error> {
        let app = vm.state::<App>()?;
        self.last = Some(note);
        app.commands.borrow_mut().push((note, velocity));
        Ok(())
    }

    #[wren]
    fn connect(&mut self, input: Input) {
        self.input = match input {
            Input::Const(number) => format!("const {number}"),
            Input::Node(id) => format!("node {id}"),
            Input::Bus(id) => format!("bus {id}"),
        };
    }

    #[wren(getter)]
    fn input(&self) -> &str {
        &self.input
    }

    #[wren(getter)]
    fn last(&self) -> Option<u8> {
        self.last
    }
}

struct Zone {
    offset: usize,
    len: usize,
    low: u8,
    high: u8,
    root: u8,
}

#[derive(WrenForeign)]
#[wren_class(no_constructor)]
struct Keymap {
    zones: Vec<Zone>,
}

#[wren_methods]
impl Keymap {
    /// Lists in lists in lists.
    #[wren(static)]
    fn from(vm: &Vm, zones: Vec<(List<'_>, u8, u8, u8)>) -> Result<Self, Error> {
        let mut pool = vm.state::<App>()?.pool.borrow_mut();
        let mut table = Vec::new();
        for (samples, low, high, root) in zones {
            table.push(Zone {
                offset: pool.len(),
                len: samples.len(),
                low,
                high,
                root,
            });
            for sample in samples.iter() {
                pool.push(sample.to::<f32>()?);
            }
        }
        Ok(Self { zones: table })
    }

    #[wren]
    fn describe(&self) -> Vec<Vec<f64>> {
        let zones = self.zones.iter();
        let zone = |zone: &Zone| {
            let keys = [zone.low, zone.high, zone.root].map(f64::from);
            [&[zone.offset as f64, zone.len as f64], &keys[..]].concat()
        };
        zones.map(zone).collect()
    }
}

fn vm() -> (Vm, Rc<RefCell<String>>) {
    let output = Rc::new(RefCell::new(String::new()));
    let out = output.clone();
    let mut vm = Vm::new(Config {
        write: Box::new(move |text| out.borrow_mut().push_str(str::from_utf8(text).unwrap())),
        bindings: Bindings::new()
            .add::<Metro>()
            .add::<Synth>()
            .add::<Node>()
            .add::<Bus>()
            .add::<Keymap>(),
        state: Some(Box::new(App::default())),
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..Config::default()
    });
    // The declarations of classes without `#[wren_methods]` are not needed often.
    let plain = "foreign class Node {}\nforeign class Bus {\nconstruct new() {}\n}";
    for source in [
        &Metro::to_wren(),
        &Synth::to_wren(),
        &Keymap::to_wren(),
        plain,
    ] {
        vm.interpret("main", source).unwrap();
    }
    (vm, output)
}

#[test]
fn a_timer_keeps_a_function() -> Result<(), Error> {
    let (mut vm, output) = vm();
    vm.interpret(
        "main",
        "var metro = Metro.new()
var other = Metro.new()
{
  var beats = []
  metro.start(Fn.new {|stage|
    beats.add(stage)
    System.print(beats)
    if (stage == 3) metro.stop()
    if (stage == 2) other.start(Fn.new { System.print(\"other\") }, 0.1)
  }, 0.5)
}",
    )?;
    for now in (0..=2400).step_by(300) {
        tick(&mut vm, now)?;
    }
    let expected = "[1]\n[1, 2]\nother\n[1, 2, 3]\nother\nother\nother\n";
    assert_eq!(output.take(), expected);
    Ok(())
}

#[test]
fn an_argument_can_have_several_types() -> Result<(), Error> {
    let (mut vm, output) = vm();
    let node = vm.create(Node { id: 7 })?;
    vm.interpret(
        "main",
        "var synth = Synth.new()
System.print(synth.last)
synth.noteOn(60, 100)
System.print(synth.last)
var connect = Fn.new {|input|
  synth.connect(input)
  System.print(synth.input)
}
connect.call(1.5)
connect.call(Bus.new())
System.print(Fiber.new { connect.call(\"x\") }.try())
System.print(Fiber.new { synth.noteOn(300, 1) }.try())",
    )?;
    let connect: Function = vm.variable("main", "connect")?.to()?;
    vm.call(&connect, (&node,))?;
    assert_eq!(
        output.take(),
        "null\n60\nconst 1.5\nbus 0
Argument 1 must be a number, Node or Bus.
Argument 1 must be a whole number from 0 to 255.\nnode 7\n"
    );
    assert_eq!(*vm.state::<App>()?.commands.borrow(), [(60, 100)]);
    Ok(())
}

#[test]
fn nested_lists_are_checked_and_converted() -> Result<(), Error> {
    let (mut vm, output) = vm();
    vm.interpret(
        "main",
        "System.print(Keymap.from([[[0.5, 1], 0, 63, 48], [[2], 64, 127, 72]]).describe())
var from = Fn.new {|zones| System.print(Fiber.new { Keymap.from(zones) }.try()) }
from.call([[[1], 0, 63]])
from.call([[[\"x\"], 0, 63, 1]])
from.call([[1, 0, 63, 1]])
from.call(1)
System.print(Keymap.from([]).describe())",
    )?;
    assert_eq!(
        output.take(),
        "[[0, 2, 0, 63, 48], [2, 1, 64, 127, 72]]
Element 0 of argument 1 must be a list of length 4.
The value must be a number.
Element 0 of element 0 of argument 1 must be a list.
Argument 1 must be a list.
[]\n"
    );
    Ok(())
}

#[test]
fn the_state_must_have_the_right_type() {
    let (vm, _) = vm();
    assert!(vm.state::<App>().is_ok());
    let error = vm.state::<u8>().err().unwrap().to_string();
    assert_eq!(error, "The state of the VM is not a u8.");
    assert!(Vm::new(Config::default()).state::<App>().is_err());
}
