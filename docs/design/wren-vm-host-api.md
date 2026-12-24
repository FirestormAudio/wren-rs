# Using `wren-vm` from Rust

How Rust programs embed the safe Rust VM. All of it is implemented. The C VM stays the default.

- Foreign classes are Rust structs with `#[derive(WrenForeign)]` and `#[wren_methods]`, with the same source as today.
- Rust calls Wren with typed arguments and results. Handles release themselves. Errors are `Result`s.
- Unlike with the C VM, a foreign method can call back into Wren. It asks for that with a `vm: &mut Vm` parameter.
- What was read from the VM can't be kept while Wren code runs. The compiler checks this.

## In use

```rust
fn run(source: &str) -> Result<(), Error> {
    let bindings = Bindings::new().add::<Counter>();
    let mut vm = Vm::new(Config { bindings, ..Config::default() });
    vm.interpret("main", &Counter::to_wren())?; // foreign class Counter { ... }
    vm.interpret("main", source)?;
    let area: Function = vm.variable("main", "area")?.to()?;
    let size: f64 = vm.call(&area, (3, 4.5))?.to()?;
    let list = vm.create(["a", "b"])?; // a Handle
    vm.list_mut(&list)?.push(size)?;
    let text: &str = vm.invoke(&list, "join(_)", (", ",))?.to()?;
    println!("{text}"); // a, b, 13.5
    Ok(())
}

#[derive(WrenForeign)]
struct Counter { value: f64 }

#[wren_methods]
impl Counter {
    #[wren(constructor)] fn new(value: f64) -> Self { Self { value } }

    #[wren] fn add(&mut self, amount: f64) { self.value += amount; }

    #[wren(name = "addAll")] fn add_all(&mut self, numbers: List<'_>) -> Result<(), Error> { // borrows the list, copies nothing
        for number in numbers.iter() { self.value += number.to::<f64>()?; }
        Ok(())
    }

    #[wren] fn times(&self, vm: &mut Vm, body: Function) -> Result<(), Error> { // calls Wren
        for i in 0..self.value as u32 { vm.call(&body, (i,))?; }
        Ok(())
    }
}
```

An `Err` aborts the calling fiber with that message, and `Fiber.try` catches it as usual. `vm.method("join(_)")?` looks a name up
once, for repeated calls. Without macros, a method is a closure:
`bindings.class("main", "Led").static_method("on(_)", |call| { led(call.arg(1)?); call.returns(()) })`.

## Three bindings of `deluge-wren`

**1. A timer that keeps a function** (`Metro`). Today, shortened:

```rust,ignore
static mut STATE: State = State::EMPTY; // rule in a comment: never borrow it across a wrenCall
fn metro_start_impl<S: SlotApi>(vm: &S) {
    let (cb, seconds) = (vm.get_handle(1), vm.get_f(2) as f32); // `cb` may be anything
    let m = &mut state().metro[unsafe { vm.foreign_mut::<MetroObj>(0) }.idx as usize];
    if !m.cb.0.is_null() { vm.release_handle(m.cb); } // also in `stop`; `reset` has to null it instead
    m.cb = cb; /* ... */
}
vm.ensure_slots(2); vm.set_handle(0, cb); vm.set_f(1, stage as f64); vm.call(call); // in `tick`
```

New. `App` is the program's own type, given to the VM as `Config::state`:

```rust
#[wren_methods]
impl Metro {
    #[wren(constructor)] fn new(vm: &Vm) -> Result<Self, Error> { Ok(Self { index: vm.state::<App>()?.new_timer() }) }

    #[wren] fn start(&self, vm: &Vm, callback: Function, seconds: f64) -> Result<(), Error> {
        let app = vm.state::<App>()?;
        app.timers.borrow_mut()[self.index] = Some(Timer::new(callback, seconds, app.now())); // releases the old one
        Ok(())
    }
}

fn tick(vm: &mut Vm, now: u64) -> Result<(), Error> {
    let count = vm.state::<App>()?.timers.borrow().len();
    for index in 0..count {
        let due = vm.state::<App>()?.timers.borrow_mut()[index].as_mut().and_then(|timer| timer.due(now));
        if let Some((callback, stage)) = due { vm.call(&callback, (stage,))?; }
    }
    Ok(())
}
```

Keeping `timers` borrowed during `vm.call` does not compile.
**2. An audio object, and an argument of several types** (`Synth.noteOn`, `arg_input`). Today:

```rust,ignore
unsafe { vm.foreign_mut::<SynthObj>(0) }.alloc.note_on(vm.get_f(1) as u8, vm.get_f(2) as u8, &mut |c| host().audio_cmd(c));
match vm.slot_type(slot) {
    WrenType::Num => Input::Const(vm.get_f(slot) as f32),
    WrenType::Foreign => match unsafe { *vm.foreign_mut::<u8>(slot) } { TAG_NODE => /* ... */ }, // structs start with a tag
    _ => Input::Const(0.0),
}
```

New, without tags, as the VM knows the type of each object:

```rust
#[wren_methods]
impl Synth {
    #[wren(name = "noteOn")] fn note_on(&mut self, vm: &Vm, note: u8, velocity: u8) -> Result<(), Error> {
        let app = vm.state::<App>()?;
        self.voices.note_on(note, velocity, &mut |command| app.audio(command));
        Ok(())
    }
}

impl<'a> FromWren<'a> for Input { // now methods can have parameters of this type
    const EXPECTED: &'static str = "a number, Node or Bus";
    fn from_wren(value: Value<'a>) -> Result<Self, Mismatch> {
        if let Some(number) = value.get::<f64>() { return Ok(Input::Const(number as f32)); }
        if let Some(node) = value.get::<Ref<Node>>() { return Ok(Input::Node(node.id)); }
        if let Some(bus) = value.get::<Ref<Bus>>() { return Ok(Input::Bus(bus.id)); }
        Err(Mismatch::Type)
    }
}
```

**3. The hardest: lists in lists in lists** (`Keymap.from([[samples, low, high, root], ...])`). Today it takes 100 lines: two
passes over five numbered slots. Each read needs a check first, as a wrong type is undefined behavior:

```rust,ignore
for z in 0..n_zones { // slots: 1=zones, 2=zone, 3=its samples, 4=scratch
    vm.get_list_element(1, z as i32, 2);
    if vm.slot_type(2) != WrenType::List { /* defaults */ continue; }
    /* the same for the samples in slot 3, then for each of them: get_list_element(3, i, 4), get_f(4) */
    let low = if zc > 1 { vm.get_list_element(2, 1, 4); vm.get_f(4).clamp(0.0, 127.0) as u8 } else { EMPTY_LOW };
}
```

```rust
#[wren_methods]
impl Keymap {
    #[wren(static)] fn from(vm: &Vm, zones: Vec<(List<'_>, u8, u8, u8)>) -> Result<Self, Error> {
        let mut pool = vm.state::<App>()?.pool.borrow_mut();
        let region = pool.allocate(zones.iter().map(|(samples, ..)| samples.len()).sum());
        let (mut offset, mut table) = (0, Vec::new());
        for (samples, low, high, root) in zones {
            table.push(Zone { offset, len: samples.len(), low, high, root });
            for sample in samples.iter() {
                pool.set(region, offset, sample.to::<f32>()?);
                offset += 1;
            }
        }
        Ok(Self { region, zones: table })
    }
}
```

This is stricter: a malformed zone is an error instead of silence. `value.get::<T>()`, which returns an `Option`, allows the old way.

## Rules

**Types.** `Value`, `&str`, `&[u8]`, `List`, `Map` and `Ref<T>` (a foreign object) look into the VM. `Handle`, `Function` and plain Rust
types are independent of it. `FromWren` and `IntoWren` convert numbers, `bool`, strings, `Option`, `Vec`, tuples and foreign classes.

**Foreign methods** come in two kinds, which the macro tells apart by their parameters.

- *Plain:* gets borrowed or owned arguments, and `&Vm` if it asks. It can't call Wren, and no garbage is collected while it runs.
- *With `vm: &mut Vm`:* can call Wren, and garbage can be collected during those calls, but not otherwise. Its arguments must be
  owned. For `&str` and `&T`, the macro takes care of that.

**Garbage collection.** During such a call, everything in use is on a stack or in a handle, where the collector finds it. It would
miss borrowed values, but none can exist: they borrow the `Vm`, and the call needs it mutably. Creating values never collects.

**Foreign objects** are stored as `Rc<RefCell<T>>`. A `&self` method borrows its object shared, a `&mut self` method mutably, until it
returns. The `Rc` lets a method use its object and the whole VM at once.

| What a program does | What happens |
|---|---|
| Keep a `&str`, `List`, `Value` or `Ref` while calling Wren, or after the method returned | compile error |
| Call Wren from a plain method; take a `List` in one with `&mut Vm`; send a `Vm` or `Handle` to another thread | compile error |
| Call Wren from a `&mut self` method, and use the same object there; or pass it to itself as `&T` | Wren error: `Counter is already in use.` With `&self` on both sides it works |
| Pass an argument of the wrong type | Wren error: `Argument 1 must be a number.` |
| Nest calls through Rust deeper than `Config::max_nested_calls`, which is 20 by default | Wren error: `Stack overflow.` |
| Resume a fiber that waits for a foreign method, or return to it | Wren error: `Cannot transfer to a fiber that waits for a foreign method.` |
| Yield out of a function that Rust called | `Err(Error::Yielded)`. Each call has its own fiber, which ends |
| Use a handle after its VM is gone, so with another VM | `Err`. Dropping it is always fine |
| Swap two VMs with `mem::swap` in a foreign method, or go on after catching a panic of one | panic |

A handle in a foreign object can form a cycle, such as a timer whose function uses the timer. As with the C VM, that is only freed
when the handle is replaced or the VM dropped.

- **Errors.** `Error` is `Compile`, `Runtime` (message and stack trace), `Yielded` or `Foreign` (a message from Rust; `?` makes it from a
  `&str` or `String`). If a method passes on the error of a call, the trace has the frames on both sides.
- **Modules.** `Config::resolve_module` and `load_module` are optional callbacks. If there is no source for a module with bindings, the VM uses
  the declarations from the macros. The modules of the VM come last. Names of foreign classes and methods are looked up once, when the `class` statement runs.
- **Limits.** `max_heap_size`, `max_call_depth` and `max_nested_calls` are in `Config`. Creating a value from Rust fails if that exceeds `max_heap_size` by more than 1/8. `vm.set_budget(Some(n))` (feature `budget`) allows `n` loop iterations and
  calls. All raise ordinary errors. A spent budget stays spent, so a script that catches the error fails again at its next loop or call.
  Built-in methods that go through much data count as well: one call for each 1000 bytes, list elements or map entries. Compiling with
  `meta` counts a hundred times as much. A budget doesn't limit foreign methods that run long without calling Wren.
- **Debugger.** `vm.attach_debugger(Box<dyn Debugger>)` (feature `debugger`). Its method `event(&mut self, Event, &Paused) -> Flow` runs at each new line and error,
  and can wait there, as `wren-dap` does. `Paused` shows fibers, frames, variables and fields. It can't call Wren, like today's evaluator.
  - The debugger itself checks for breakpoints and whether to pause, as it gets every line. The VM does the stepping: `Flow` starts a step,
    and `Event::Line` says when it ends. `Flow::Pass` lets a step go on, for lines where the debugger did not stop.
  - The next iteration of a loop is a new line, even if the whole loop is in one. Built-in classes have no lines.
  - An error is reported once, where it is raised, before anything is undone. That includes errors in calls through Rust.
  - Attach it before loading code. The loader then leaves out the optimizations that keep a variable's value somewhere else than in its
    own slot, and methods that only get or set a field stay functions. The alternative, tables that say where each variable is at each
    instruction, would need memory and much more code. Code that was loaded before has lines, but no names of variables,
    unless `Config::debug_info` is set, which loads all code as if a debugger were attached.

## Speed

A plain foreign method is a function pointer in the method table, next to `Method::Primitive`, and gets its arguments as a slice of the
stack. One with `&mut Vm`, or that is a closure, is called by a small function in the method table: the interpreter puts its stack and
code back into the `Vm` during the call. Measured on a PC (`tests/bindings/measure.rs`), in ns per call from a Wren loop:

| primitive | Wren function | plain foreign, without or with arguments | with `&mut Vm` | closure | with `&mut Vm`, calls a Wren function | Rust calls a Wren function |
|---|---|---|---|---|---|---|
| 5 | 9 | 8 or 12 | 25 | 26 | 73 | 52 |

Nested calls are slower than in the prototype, where they took 16-26 ns: each has its own fiber. They need about 2 KB of native stack, and
55 KB in a build without optimizations, as most of it is the interpreter's. The Deluge is not measured.

Budget and debugger are in a second instance of the interpreter loop, made from the same generic function. It only runs while there is one
of them. Without the features, the normal loop executes the same instructions as before. With them, but without a budget or debugger, the
benchmarks execute up to 3% more, because the compiler makes other choices. A budget costs 16-25% more instructions, and a debugger
that does nothing 2.7-2.9 times as many. Code size for `thumbv7em-none-eabihf`, with LTO, in KB (1000 bytes):

| `opt-level` | neither | `budget` | `debugger` | both |
|---|---|---|---|---|
| 3 | 416 | +22 | +29 | +33 |
| `s` | 295 | +19 | +24 | +27 |

## One set of bindings for both VMs

The macros can generate code that names only `::wren::...`, and each VM's crate supplies those names. The dependency then picks the VM:
`wren = "0.5"` is C, `wren = { package = "wren-vm", version = "0.5" }` is Rust. Only the set-up of the VM differs. With a prototype
of the macros, the bindings in three examples and `tests/macros.rs` of `crates/wren` compile unchanged for the new API.

- **With both VMs:** all that worked before, and `&T`, `&str`, `Vec`, `Handle` and `Function`. The tests in `crates/wren/tests/bindings` run
  with both.
- **Only with `wren-vm`:** `&Vm` and `&mut Vm` in foreign methods, and so `vm.state()`, as the C VM can't be entered again. With C they are
  compile errors. Also `Value::kind` and `Error::Yielded`, which is an `Error::Foreign` with C. Modules with bindings declare themselves
  when they are imported, while the C VM needs their source.
- **Only with C:** `IntoWren` for `Value`, `WrenSlotApi` and `#[wren_allocate]`, `register`, `class_name` and `constructor_signature`.
- **Different:** `wren-vm` doesn't catch panics of foreign methods. They pass through to the program, which can then only drop the VM. The C
  VM aborts the fiber. The `Display` text of `Error::Foreign` is only the message. Calls are `vm.call(&function, args)`, as the VM is borrowed.
- **Cost:** `wren-core` gets the conversions, safe handles, and the unsafe code that the macros now generate. All bindings need tests with
  both VMs. The macros also get `#[wren_class(no_constructor)]`, for objects that only Rust makes.

`deluge-wren` also runs on a third VM, `wren-sys` (C without `std`). Its bindings can use the macros once the firmware uses `wren-vm`.

## What the existing code does that this can't

- **`SlotApi::foreign_mut<T>(&self) -> &mut T`** trusts the caller about the type and aliasing, which no safe API can. So `SlotApi` can't be
  implemented, and its bindings (about 170 functions, mostly a few lines each) have to be rewritten.
- **State in `static mut`.** A `Vm` or `Handle` can't be in a plain `static`. They move to `Config::state` and the task that runs the VM.
- **A heap of its own.** `wren-sys` fills SRAM before SDRAM. The Rust VM uses the program's global allocator.
- **Objects as errors.** `Fiber.abort(object)` reaches Rust only as `[error object]`, as today.

## Rejected

- **All methods can call Wren:** each call would pay for it, and no argument could be borrowed.
- **Registering each value that Rust sees** (V8) or **a lifetime for each call** (`gc-arena`): slower, or harder than borrowing the `Vm`.
- **Taking an object out of the VM while its method runs,** instead of `RefCell`: smaller, but `&self` methods couldn't nest.

## Decisions

1. **Bindings for both VMs:** one source, and the dependency picks the VM.
2. **Calling Wren from foreign methods:** with `&mut Vm`.
3. **An object that is already in use:** a Wren error.
4. **Numbered slots:** none, only `call.arg(1)`.
5. **Numbers that don't fit,** such as 300 for a `u8`: a Wren error.
6. **Methods without a result:** return the receiver, as with C today.
7. **Debugger and budget:** in a second copy of the interpreter loop, each behind a Cargo feature.
