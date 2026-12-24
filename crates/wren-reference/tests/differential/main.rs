//! Runs the same scripts with upstream Wren, with wren-core, which has its own
//! compiler, and with wren-vm, and expects the same behavior.

mod modules;
mod programs;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use programs::Programs;

use wren_core::vm::CWrenVm;
use wren_core::WrenError;

/// Counts the memory of each thread.
struct Counting;

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: `System` does the work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.get().wrapping_add(layout.size());
        LIVE.set(live);
        PEAK.set(PEAK.get().max(live));
        // SAFETY: the caller's promise.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        LIVE.set(LIVE.get().saturating_sub(layout.size()));
        // SAFETY: the caller's promise.
        unsafe { System.dealloc(memory, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// Printed text, followed by the message of an uncaught runtime error.
    output: String,
    compiles: bool,
    /// The module, line and function of each call that led to a runtime error.
    trace: Vec<String>,
}

impl Outcome {
    fn compile_error() -> Self {
        Self {
            output: String::new(),
            compiles: false,
            trace: Vec::new(),
        }
    }
}

/// Nothing if the script takes too long.
fn upstream(source: &str) -> Option<Outcome> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wren-reference"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(source.as_bytes()).unwrap();
    drop(stdin);
    let result = child.wait_with_output().unwrap();
    // On Windows, a crash has an exit code too.
    if !matches!(result.status.code(), Some(0 | 1 | 3)) {
        // It continues with fibers that already ended if others that they called
        // before fail.
        assert!(source.contains(".transfer"), "upstream crashed:\n{source}");
        return None;
    }

    if result.status.code() == Some(3) {
        return None;
    }

    let output = String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n");
    if output.starts_with("compile error") {
        return Some(Outcome::compile_error());
    }
    // One mistake can cause several errors, and the compilers differ in how many.
    let mut lines: Vec<_> = output.split_inclusive('\n').collect();
    lines.dedup_by(|b, a| [a, b].iter().all(|line| line.starts_with("compile error")));
    let output = lines.concat();
    // The error itself comes before the calls, and has no module.
    let errors = String::from_utf8_lossy(&result.stderr);
    let mut initializer = "";
    let calls = errors.lines().filter_map(|line| {
        let (place, function) = line.strip_prefix('[')?.split_once("] ")?;
        let (module, line) = place.split_once(" line ")?;
        if module == "?" || function.starts_with("Error") {
            return None;
        }
        // Our compiler names all of these the same.
        let is_block = function.ends_with(" block argument");
        let function = match function {
            _ if is_block => "<block>",
            // The function that creates the object, and then calls the initializer.
            "" => initializer,
            _ => function,
        };
        initializer = function.strip_prefix("init ").unwrap_or_default();
        Some(format!("{module}:{line} {function}"))
    });
    Some(Outcome {
        output,
        compiles: true,
        trace: calls.collect(),
    })
}

fn wren_core(source: &str) -> Outcome {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut vm = CWrenVm::new(move |text| out.lock().unwrap().push_str(text));
    let result = vm.interpret("main", source);
    let mut output = output.lock().unwrap().clone();
    let mut trace = Vec::new();
    match result {
        Ok(()) => (),
        Err(WrenError::Runtime(error)) => {
            writeln!(output, "runtime error: {}", error.message).unwrap();
            let calls = error.trace.iter();
            trace.extend(
                calls.map(|call| format!("{}:{} {}", call.module, call.line, call.function)),
            );
        }
        Err(_) => return Outcome::compile_error(),
    }
    Outcome {
        output,
        compiles: true,
        trace,
    }
}

fn wren_vm(source: &str) -> Outcome {
    in_thread(source, |_| ())
}

/// With a budget, and a debugger that looks at all variables.
#[cfg(feature = "watched")]
fn watched_wren_vm(source: &str) -> Outcome {
    use wren_vm::debugger::{Debugger, Event, Flow, Paused};

    #[derive(Default)]
    struct Looker {
        events: u32,
        seen: usize,
    }

    impl Debugger for Looker {
        fn event(&mut self, _: Event, paused: &Paused<'_>) -> Flow {
            self.events += 1;
            // Long loops would take too long otherwise.
            if self.events < 1000 {
                for frame in paused.fibers().take(5).flat_map(|it| it.frames().take(5)) {
                    let variables = frame.locals().chain(frame.upvalues());
                    for (_, value) in variables.chain([("this", frame.receiver())]) {
                        self.seen += format!("{value:?}").len();
                        self.seen += paused.fields(value).count();
                    }
                }
            }
            [Flow::Pass, Flow::StepOver, Flow::StepIn][self.events as usize % 3]
        }
    }

    in_thread(source, |vm| {
        vm.set_budget(Some(u64::MAX));
        vm.attach_debugger(Box::<Looker>::default());
    })
}

/// Runs the script in a thread, which is left behind if it takes too long.
fn in_thread(source: &str, prepare: fn(&mut wren_vm::Vm)) -> Outcome {
    let (sender, receiver) = mpsc::channel();
    let source = source.to_string();
    std::thread::spawn(move || drop(sender.send(run_wren_vm(&source, prepare, 1 << 30, 0))));
    let outcome = receiver.recv_timeout(Duration::from_secs(20));
    outcome.unwrap_or_else(|_| Outcome {
        output: "the VM panicked or did not finish".into(),
        compiles: true,
        trace: Vec::new(),
    })
}

/// Runs the script `repeat` more times in the same VM, without comparing that.
fn run_wren_vm(
    source: &str,
    prepare: fn(&mut wren_vm::Vm),
    max_heap_size: usize,
    repeat: usize,
) -> Outcome {
    let output = Rc::new(RefCell::new(Vec::new()));
    let (out, errors) = (output.clone(), output.clone());
    let mut parts = source.split('\x01');
    let source = parts.next().unwrap();
    let modules: Vec<_> = parts
        .filter_map(|part| part.split_once('\n'))
        .map(|(name, source)| (name.to_string(), source.to_string()))
        .collect();
    let before = LIVE.get();
    let mut vm = wren_vm::Vm::new(wren_vm::Config {
        write: Box::new(move |text| out.borrow_mut().extend_from_slice(text)),
        load_module: Some(Box::new(move |name| {
            let found = modules.iter().find(|module| module.0 == name);
            found.map(|module| module.1.clone())
        })),
        compile_error: Box::new(move |error| {
            let line = error.line(&error.diagnostics[0]);
            writeln!(errors.borrow_mut(), "compile error in line {line}").unwrap();
        }),
        // Collect often, to find objects that are collected too early.
        initial_heap_size: 0,
        min_heap_size: 1 << 16,
        heap_growth_percent: 10,
        max_heap_size,
        ..wren_vm::Config::default()
    });
    prepare(&mut vm);
    // The limit doesn't count for a new VM, and may be less than it needs.
    let limit = max_heap_size.max(LIVE.get() - before);
    PEAK.set(LIVE.get());
    let result = vm.interpret("main", source);
    let written = output.clone();
    let mut output = output.borrow().clone();
    for number in 0..repeat {
        drop(vm.interpret(&format!("again {number}"), source));
    }
    let used = PEAK.get() - before;
    // What the documentation of the limit allows, and the output while it grows.
    let allowed = limit + limit / 28 + 120_000 + 3 * written.borrow().capacity();
    assert!(used <= allowed, "{used} bytes with limit {limit}");
    let mut trace = Vec::new();
    match result {
        Ok(()) => (),
        Err(wren_vm::Error::Runtime(error)) => {
            writeln!(output, "runtime error: {}", error.message).unwrap();
            let calls = error.trace.iter();
            trace.extend(
                calls.map(|call| format!("{}:{} {}", call.module, call.line, call.function)),
            );
        }
        Err(_) => return Outcome::compile_error(),
    }
    Outcome {
        output: String::from_utf8_lossy(&output).into_owned(),
        compiles: true,
        trace,
    }
}

/// One of the VMs to compare with upstream.
type Run = fn(&str) -> Outcome;

/// Describes the difference between upstream and `run`, if there is one.
fn compare(run: Run, source: &str) -> Option<String> {
    // Upstream counts a line too many after a hexadecimal number at the end of one.
    let source = &source.replace("0x7f\n", "0x7f \n");
    let expected = upstream(source)?;
    let actual = run(source);
    if expected == actual {
        return None;
    }
    // After transfers, a fiber can return or fail when its caller has ended.
    // Upstream continues with the caller then, and this VM ends with an error.
    if source.contains(".transfer") {
        let output = actual.output.trim_end();
        let (before, last) = output.rsplit_once('\n').unwrap_or(("", output));
        if last.starts_with("runtime error") && expected.output.starts_with(before) {
            return None;
        }
    }
    let mut lines = expected.output.lines().zip(actual.output.lines());
    let difference = lines.find(|(a, b)| a != b);
    let ends = (expected.output.lines().last(), actual.output.lines().last());
    Some(format!(
        "{source}\n==> upstream and this VM:\nfirst different line: {difference:?}\n\
         last line: {ends:?}\ncompiles: {}, {}\ncalls: {:?}, {:?}\n",
        expected.compiles, actual.compiles, expected.trace, actual.trace
    ))
}

/// Like [`compare`], but leaves out all parts of the script, except the first,
/// that the difference does not need.
fn compare_parts(run: Run, mut parts: Vec<String>) -> Option<String> {
    let mut difference = compare(run, &parts.concat())?;
    let mut index = parts.len();
    while index > 1 {
        index -= 1;
        let part = parts.remove(index);
        match compare(run, &parts.concat()) {
            Some(smaller) => difference = smaller,
            None => parts.insert(index, part),
        }
    }
    Some(difference)
}

/// Generates random programs. All of them compile, but they may fail at run
/// time, in which case the error has to be the same.
struct Generator {
    state: u64,
}

impl Generator {
    /// A number below `bound` (xorshift64*).
    fn below(&mut self, bound: usize) -> usize {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let random = self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32;
        random as usize % bound
    }

    fn pick(&mut self, choices: &[&str]) -> String {
        choices[self.below(choices.len())].to_string()
    }

    fn expression(&mut self, depth: usize) -> String {
        if depth == 0 || self.below(5) == 0 {
            return self.pick(&[
                "0",
                "1",
                "2",
                "-1",
                "3.5",
                "255",
                "-0.0",
                "1e300",
                "4294967296",
                "0x7f",
                "true",
                "false",
                "null",
                "\"\"",
                "\"ab\"",
                "\"é\\0\"",
                "a",
                "b",
                "c",
                "[]",
                "{}",
                "Num",
            ]);
        }
        let next = depth - 1;
        match self.below(16) {
            0..=5 => {
                let operator = self.pick(&[
                    "+", "-", "*", "/", "%", "<", ">", "<=", ">=", "==", "!=", "&", "|", "^", "<<",
                    ">>", "&&", "||", "is",
                ]);
                let (left, right) = (self.expression(next), self.expression(next));
                // Leaving out the parentheses tests precedence.
                if self.below(2) == 0 {
                    format!("({left}) {operator} ({right})")
                } else {
                    format!("{left} {operator} {right}")
                }
            }
            6 => {
                let operator = self.pick(&["-", "!", "~"]);
                format!("{operator}{}", self.expression(next))
            }
            7 => format!(
                "({} ? {} : {})",
                self.expression(next),
                self.expression(next),
                self.expression(next)
            ),
            8 => format!("[{}, {}]", self.expression(next), self.expression(next)),
            9 => format!("\"<%({})>\"", self.expression(next).replace('"', "\\\"")),
            10 => {
                let getter = self.pick(&["abs", "count", "toString", "type", "floor", "isEmpty"]);
                format!("({}).{getter}", self.expression(next))
            }
            11 => format!("({})[{}]", self.expression(next), self.expression(next)),
            12 => format!("(a = {})", self.expression(next)),
            13 => format!(
                "Fn.new {{|c| {} }}.call({})",
                self.expression(next),
                self.expression(next)
            ),
            14 => format!("Point.new({}).sum", self.expression(next)),
            _ => format!(
                "Point.make({}) {{|c| {} }}",
                self.expression(next),
                self.expression(next)
            ),
        }
    }

    fn block(&mut self, depth: usize) -> String {
        let mut block = String::from("{\n");
        for _ in 0..=self.below(3) {
            block += &self.statement(depth);
        }
        block + "}"
    }

    fn statement(&mut self, depth: usize) -> String {
        let value = self.expression(2);
        if depth == 0 {
            return format!("System.print({value})\n");
        }
        let next = depth - 1;
        match self.below(9) {
            0 => format!("a = {value}\n"),
            1 => format!("{{\nvar b = {value}\nSystem.print(b)\nc = Fn.new {{ b }}.call()\n}}\n"),
            2 => format!(
                "if ({value}) {} else {}\n",
                self.block(next),
                self.block(next)
            ),
            3 => format!(
                "for (b in 0...3) {{\nvar d = b\nif ({value}) break\nif (d == 1) continue\n{}}}\n",
                self.statement(next)
            ),
            4 => format!(
                "{{\nvar n = 0\nwhile (n < 4) {{\nn = n + 1\nvar e = n\nif (e == 3) {}\n{}}}\n}}\n",
                self.pick(&["break", "continue"]),
                self.statement(next)
            ),
            5 => format!("System.print(Fiber.new {}.try())\n", self.block(next)),
            6 => format!(
                "c = Fn.new {{\n{}return {value}\n}}.call()\n",
                self.statement(next)
            ),
            _ => format!("System.print({value})\n"),
        }
    }

    /// Spreads expressions over several lines, which decides the lines of errors.
    fn break_lines(&mut self, source: &str) -> String {
        let mut result = String::new();
        for word in source.split_inclusive(' ') {
            result.push_str(word);
            let can_break = matches!(
                word,
                "+ " | "- "
                    | "* "
                    | "/ "
                    | "% "
                    | "< "
                    | "== "
                    | "&& "
                    | "|| "
                    | "is "
                    | "? "
                    | ".. "
            ) || word.ends_with(", ");
            // Classes can't break after `is`.
            if can_break && !source.contains("class") && self.below(3) == 0 {
                result.push('\n');
            }
        }
        result
    }

    fn program(&mut self) -> String {
        let mut program = String::from(
            "
class Base {
  construct new(x) { _x = x }
  sum { _x }
  static make(x, f) { f.call(x) }
}
class Point is Base {
  construct new(x) {
    super(x)
    _y = 1
    __count = (__count == null) ? 1 : __count + 1
  }
  sum { \"%(super.sum)/%(_y)/%(__count > 0)\" }
  static make(x, f) { [super(x, f), x] }
}
var a = 1
var b = \"text\"
var c = [1, 2, 3]
",
        );
        for _ in 0..40 {
            // An error only ends its own part.
            let block = self.block(2);
            let block = self.break_lines(&block);
            writeln!(program, "System.print(Fiber.new {block}.try())").unwrap();
        }
        program
    }
}

#[test]
fn random_programs_behave_the_same() {
    for seed in 1..=150 {
        for run in [wren_core, wren_vm] {
            if let Some(difference) = compare(run, &Generator { state: seed }.program()) {
                panic!("seed {seed}\n{difference}");
            }
        }
    }
}

/// Compares programs without fibers.
///
/// This takes a few seconds. To compare more programs, set
/// `DIFFERENTIAL_SECONDS` to the time to spend. `prepare` can change each part of a
/// program first.
fn compare_simple_programs(run: Run, prepare: fn(String) -> String) {
    compare_programs(run, |seed| {
        let parts = Programs::new(seed).program().into_iter();
        parts.map(prepare).collect()
    });
}

/// Compares the programs that `generate` returns the parts of.
fn compare_programs(run: Run, generate: impl Fn(u64) -> Vec<String>) {
    let seconds = std::env::var("DIFFERENTIAL_SECONDS").ok();
    let seconds = seconds.map(|seconds| seconds.parse().expect("not a number of seconds"));
    let (count, seconds) = seconds.map_or((400, 20), |seconds| (u64::MAX, seconds));
    let start = Instant::now();
    let mut compared = 0;
    let mut differences = Vec::new();
    for seed in 1..=count {
        if start.elapsed() > Duration::from_secs(seconds) || differences.len() == 5 {
            break;
        }
        let mut lines = Generator { state: seed };
        let parts = generate(seed).into_iter();
        let parts = parts.map(|part| lines.break_lines(&part)).collect();
        let difference = compare_parts(run, parts);
        differences.extend(difference.map(|difference| format!("seed {seed}\n{difference}")));
        compared += 1;
    }
    println!("compared {compared} programs");
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn simple_random_programs_behave_the_same_in_wren_core() {
    // wren-core replaces text that is not valid UTF-8, such as half of a character,
    // even if the other half follows.
    compare_simple_programs(wren_core, |part| {
        let part = part.replace("\\u20ac", "z");
        part.replace(|c: char| !c.is_ascii(), "z")
    });
}

#[test]
fn simple_random_programs_behave_the_same_in_wren_vm() {
    compare_simple_programs(wren_vm, |part| part);
}

#[test]
fn maps_behave_the_same_in_wren_vm() {
    compare_programs(wren_vm, |seed| Programs::new(seed).map_program());
}

/// The budget and the debugger use a second instance of the interpreter loop, and
/// the debugger also other code.
#[cfg(feature = "watched")]
#[test]
fn random_programs_behave_the_same_with_a_debugger() {
    compare_simple_programs(watched_wren_vm, |part| part);
    compare_programs(watched_wren_vm, |seed| Programs::new(seed).fiber_program());
    compare_programs(watched_wren_vm, modules::program);
    compare_super(watched_wren_vm);
}

#[test]
fn fibers_behave_the_same_in_wren_vm() {
    compare_programs(wren_vm, |seed| Programs::new(seed).fiber_program());
}

#[test]
fn random_modules_behave_the_same_in_wren_vm() {
    compare_programs(wren_vm, modules::program);
}

/// With too little memory, programs end with an error, or do what they should.
#[test]
fn random_programs_with_little_memory_fail_cleanly() {
    let limited = Mutex::new(0);
    // Nothing if it takes too long.
    let run = |source: &str, limit| {
        let (sender, receiver) = mpsc::channel();
        let script = source.to_string();
        std::thread::spawn(move || drop(sender.send(run_wren_vm(&script, |_| (), limit, 2))));
        match receiver.recv_timeout(Duration::from_secs(20)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("panic with {limit}:\n{source}"),
            outcome => outcome.ok(),
        }
    };
    let check = |source: &str, seed: u64| {
        // Some programs take very long with upstream too.
        let Some(expected) = run(source, 1 << 30) else {
            return;
        };
        for step in 0..8 {
            // A new VM uses about 160 KB.
            let limit = 150_000 + step * 40_000 + seed as usize * 7919 % 40_000;
            let actual = run(source, limit).unwrap_or_else(|| panic!("too slow: {source}"));
            let errors = ["Out of memory.", "Stack overflow."];
            if errors.iter().any(|error| actual.output.contains(error)) {
                *limited.lock().unwrap() += 1;
            } else {
                assert_eq!(actual, expected, "{source}");
            }
        }
    };
    let seconds = std::env::var("DIFFERENTIAL_SECONDS").ok();
    let seconds = seconds.map(|seconds| seconds.parse().expect("not a number of seconds"));
    let (count, seconds) = seconds.map_or((40, 20), |seconds| (u64::MAX, seconds));
    let start = Instant::now();
    for seed in 1..=count {
        if start.elapsed() > Duration::from_secs(seconds) {
            break;
        }
        check(&Generator { state: seed }.program(), seed);
        check(&Programs::new(seed).program().concat(), seed);
        check(&Programs::new(seed).map_program().concat(), seed);
        check(&Programs::new(seed).fiber_program().concat(), seed);
        check(&modules::program(seed).concat(), seed);
    }
    let limited = limited.into_inner().unwrap();
    println!("{limited} programs had too little memory");
    assert!(limited > 0);
}

const SUPER_CLASSES: &str = "
class A {
  construct new() { _log = [] }
  construct new(x) { _log = [x] }
  log { _log }
  foo { \"getter\" }
  foo() { \"no arguments\" }
  foo(x) { \"one %(x)\" }
  foo(x, f) { f.call(x) }
  foo=(v) { _log.add(\"set %(v)\") }
  [i] { \"at %(i)\" }
  [i]=(v) { \"set at %(i) %(v)\" }
  +(x) { \"plus %(x)\" }
  - { \"minus\" }
}
class B is A {
  construct new() { super(BODY1) }
  BODY2
}
var b = B.new()
System.print(b.log)
";

#[test]
fn super_behaves_the_same_in_wren_core() {
    compare_super(wren_core);
}

#[test]
fn super_behaves_the_same_in_wren_vm() {
    compare_super(wren_vm);
}

fn compare_super(run: Run) {
    let cases = [
        // (arguments of the constructor's super call, more members, use)
        ("", "", ""),
        ("5", "", ""),
        ("5)\nsuper.foo = 1\nSystem.print(super.foo(2)", "", ""),
        (")\nSystem.print(super.foo", "", ""),
        (")\nSystem.print(super.foo()", "", ""),
        ("", "bar { super.foo }", "b.bar"),
        ("", "bar { super.foo() }", "b.bar"),
        ("", "bar { super.foo(1) }", "b.bar"),
        ("", "bar { super.foo(1) {|x| x + 1 } }", "b.bar"),
        ("", "bar { super.foo = 3 }", "[b.bar, b.log]"),
        ("", "bar { super.foo.count }", "b.bar"),
        ("", "bar { super.nope }", "b.bar"),
        ("", "foo { super }", "b.foo"),
        ("", "foo { super() }", "b.foo"),
        ("", "foo { super(4) }", "b.foo"),
        ("", "foo() { super }", "b.foo()"),
        ("", "foo() { super() }", "b.foo()"),
        ("", "foo(x) { super(x) }", "b.foo(2)"),
        ("", "foo(x) { super }", "b.foo(2)"),
        ("", "foo(x) { super(x) {|y| y * 2 } }", "b.foo(2)"),
        ("", "foo(x) { Fn.new { super(x) }.call() }", "b.foo(2)"),
        ("", "foo=(x) { super(x) }", "[b.foo = 2, b.log]"),
        ("", "[i] { super(i) }", "b[1]"),
        ("", "[i] { super[i] }", "b[1]"),
        ("", "[i]=(v) { super(i, v) }", "b[1] = 2"),
        ("", "+(x) { super(x) }", "b + 1"),
        ("", "- { super }", "-b"),
        ("", "- { super() }", "-b"),
        ("", "static make { super }", "B.make"),
        ("", "static make { super.name }", "B.make"),
        ("", "static make { super.toString }", "B.make"),
    ];
    let differences: Vec<_> = cases
        .iter()
        .filter_map(|(constructor, members, usage)| {
            let classes = SUPER_CLASSES
                .replace("BODY1", constructor)
                .replace("BODY2", members);
            compare(run, &format!("{classes}System.print([{usage}])"))
        })
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn edge_cases_behave_the_same_in_wren_core() {
    let differences: Vec<_> = EDGE_CASES
        .iter()
        .filter_map(|source| compare(wren_core, source))
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn edge_cases_behave_the_same_in_wren_vm() {
    let differences: Vec<_> = EDGE_CASES
        .iter()
        .filter_map(|source| compare(wren_vm, source))
        .collect();
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

const EDGE_CASES: &[&str] = &[
        "class A {\nconstruct new() {}\n}\nA.new()._x",
        "null.__x",
        "null._x = 1",
        "class A {\nconstruct new() { this._x = 1 }\n}\nA.new()",
        // Which line of these fails?
        "null.foo(\n1,\n2\n)",
        "null\n.foo",
        "var a = null\na\n.foo\n.bar",
        "var a = \"a\"\na\n.trim()\n.foo {|x|\nx\n}\n.bar",
        "var a = [1]\na[\n\"b\"\n]\n.c",
        "var a = [1]\na[\n\"b\"\n] = \n2",
        "var a = [1]\na\n.b\n= 2",
        "var a = 1\na.b =\n\n2",
        "var a = 1 +\n\n2 +\nnull +\n3",
        "-\"\"\"\na\nb\"\"\"",
        "var a = \"\"\"\na\nb\"\"\" + 1 +\n2",
        "System.print(\"a\nb%(\n1.foo\n)\nc\")",
        "class A {\ntoString { 1 }\nconstruct new() {}\n}\nSystem.print(\"a\nb%(\nA.new()\n)\nc\")",
        "for (a in\n1 +\n2) {\n1\n}",
        "for (a in 1..\n2) {\n1\n}\nfoo.bar\nvar foo",
        "if (1.foo ||\n2) {\n}",
        "while (1 &&\n2.foo) {\n}",
        "class A is Object {\nconstruct new() {\nfoo(\n1\n)\n}\n}\nA\n.new(\n)",
        "class A is Num {\n}",
        "var N = Num\nclass A is\nN {\n}",
        "class A {\nfoo {\nsuper.bar(\n1,\n2\n)\n}\nconstruct new() {}\n}\nA.new().foo",
        "class A {\nfoo {\nbar =\n1\n}\nconstruct new() {}\n}\nA.new().foo",
        "class A {\nstatic foo {\nreturn bar {\n1\n}\n}\n}\nA.foo",
        "class A {\nforeign foo(\na,\nb)\n}",
        "foreign class A {\n}",
        "import \"nope\" for\nA,\nB",
        "import \"random\" for Random,\nNope,\nOther",
        "import \"random\" for Random as\nA, Nope as\nB,\nOther",
        "var a = true ?\n1.foo :\n2",
        "var a = false ?\n1 :\n2.foo +\n1",
        "var a = [\n1,\n2.foo,\n3]",
        "var a = {\n1: 2,\n[\n]:\n3,\n4: 5}",
        "var a = {1:\n2.foo\n}",
        "Fn.new {\n1.foo\n}.call(\n)",
        "Fn.new {|a,\nb|\na +\nb }.call(\nnull,\n1\n)",
        "Fiber.new {\nFiber.abort(\n1\n)\n}\n.call(\n)",
        "System.print(\"%(1 +\n2\n)\")",
        "",
        "\u{feff}System.print(1)",
        "System.print(1) // no newline",
        "#!/usr/bin/wren\nSystem.print(1)",
        "#!inline\nclass A {}\nSystem.print(A.attributes.self)",
        "class A {\n construct new(l) {\n _x = l.map {|v|\n return v * 2\n }.toList\n }\n x { _x }\n}\nSystem.print(A.new([1, 2]).x)",
        "class A {\n construct new() {\n var f = Fn.new {\n return\n }\n System.print(f.call())\n return\n }\n}\nSystem.print(A.new())",
        "class A {\n construct new() {\n return 1\n }\n}\nA.new()",
        "class A {\n construct new() {\n class B {\n m() {\n return 1\n }\n }\n System.print(B)\n return\n }\n}\nA.new()",
        "{\nvar List = 1\nvar Map = 2\nvar Object = 3\nSystem.print([1, 2])\nSystem.print({1: 2})\nSystem.print(\"%(List)\")\nclass A {}\nSystem.print(A.supertype)\n}",
        "#a = 1\nclass A {}\n{\nvar Map = 1\nvar List = 2\n#!b = 1\nclass B {}\nSystem.print(B.attributes.self)\n}",
        "var f = Fn.new {|\na,\nb| a + b }\nSystem.print(f.call(1, 2))",
        "/* a /* nested */ comment */ System.print(1)",
        "/* unterminated",
        "System.print(\"unterminated",
        "System.print(\"%(1 + \"%(2)\")\")",
        "System.print(\"\"\"\n  raw \\n %(x)\n\"\"\")",
        "System.print(\"\\x41\\u0042\\U00000043\\e[0m\")",
        "System.print(\"\\q\")",
        "System.print(1e)",
        "System.print(1.)",
        "System.print(0xffffffffff)",
        "System.print(1.5e-3)",
        "a.b",
        "a = 1",
        "var a = a",
        "var a = 1\nvar a = 2",
        "{\nvar a = 1\nvar a = 2\n}",
        "System.print(x)\nvar x = 1",
        "var f = Fn.new { y }\nvar y = 3\nSystem.print(f.call())",
        "break",
        "return 1",
        "Fn.new { break }",
        "class A { foo { _x } }\nSystem.print(A)",
        "class A {\nconstruct new() { return 1 }\n}",
        "class A is Num {}",
        "class A {\nstatic f(x) { x }\n}\nclass B is A {\nstatic f(x) { super(x) }\n}\nSystem.print(B.f(1))",
        "class A {\nstatic f(x) { x }\n}\nclass B is A {\nstatic f(x) { super.f(x) }\n}\nSystem.print(B.f(1))",
        "class A {\nstatic f { 1 }\n}\nclass B is A {\nstatic f { super }\n}\nSystem.print(B.f)",
        "class A is A {}",
        "class A is null {}",
        "class A {\nfoo { 1 }\nfoo { 2 }\n}",
        "class A {\nstatic foo { _x }\n}",
        "this",
        "super.foo",
        "class A { ==(other) { true } }\nSystem.print(A == A)",
        "1 + 2 = 3",
        "class A {\nstatic b=(v) { System.print(v) }\n}\nA.b =\n  3",
        "var a = 1\na =\n 2\nSystem.print(a)",
        "var a = [1]\na[0] =\n 2\nSystem.print(a)",
        "class A {\nfoo { _x =\n 2 }\nbar { __y =\n 3 }\nconstruct new() {}\n}\nSystem.print([A.new().foo, A.new().bar])",
        "(a) = 1",
        "[1, 2,]\nSystem.print([1, 2,])",
        "System.print({1: 2,}[1])",
        "System.print([\n1,\n2\n])",
        "System.print(1\n+ 2)",
        "System.print(1 +\n2)",
        "[1, 2]\n  .map {|x| x + 1 }\n  .each {|x| System.print(x) }",
        "if (true) System.print(1) else System.print(2)",
        "if (true) {\n} else {\n}\nSystem.print(3)",
        "for (i in 1..3) System.print(i)",
        "for (i in 1) System.print(i)",
        "while (false) 1\nSystem.print(4)",
        "var a = 1\nvar g = Fn.new { a = a + 1 }\ng.call()\nSystem.print(a)",
        "System.print(1 is Num && !(1 is String))",
        "System.print(1..2 == (1..2))",
        "System.print((1...3).toList)",
        "System.print(true ? false ? 1 : 2 : 3)",
        "System.print(1 < 2 == true)",
        "System.print(-2.abs)",
        "System.print(-(2.abs))",
        "System.print(!true || true)",
        "Fiber.abort(\"message\")",
        "Fiber.abort([1])",
        "Fiber.new { Fiber.abort(\"inner\") }.call()",
        "null.foo(1, 2)",
        "class A {\n[i] { i }\n[i]=(v) { v }\n-  { 5 }\n!  { 6 }\nconstruct n() {}\n}\nvar a = A.n()\nSystem.print([a[1], a[1] = 2, -a, !a])",
        "#key = 1\nclass A {\n#!skip\n#group(a, b = \"c\")\nfoo { 1 }\n}\nSystem.print(A.attributes.self)\nSystem.print(A.attributes.methods.count)",
        "import \"nope\" for A",
        "import \"random\" for Random\nSystem.print(Random.new([42]).int(100))",
];

/// Static fields are local variables around the class, with the same limit.
#[test]
fn many_static_fields_behave_the_same() {
    for (locals, fields) in [(100, 100), (240, 14), (240, 15), (240, 16), (240, 40)] {
        let mut source = String::from("{\n");
        for i in 0..locals {
            writeln!(source, "var a{i} = {i}").unwrap();
        }
        source.push_str("class A {\nstatic set() {\n");
        for i in 0..fields {
            writeln!(source, "__f{i} = \"f{i}\"").unwrap();
        }
        source.push_str("}\nstatic get {\nvar all = []\n");
        for i in 0..fields {
            writeln!(source, "all.add(__f{i})").unwrap();
        }
        source.push_str("return all\n}\n}\nA.set()\nSystem.print(A.get)\n");
        for i in 0..locals {
            writeln!(source, "System.write(a{i})").unwrap();
        }
        source.push('}');
        if let Some(difference) = compare(wren_core, &source) {
            panic!("{locals} locals, {fields} fields\n{difference}");
        }
    }
}

/// Operators in a row nest in the syntax tree, but not in the code.
#[test]
fn long_chains_behave_the_same() {
    let mut sources = vec![
        format!("System.print(0{})", " + 1".repeat(20_000)),
        format!("System.print(-1{})", ".abs".repeat(20_000)),
        format!("System.print([1]{})", ".toList".repeat(5000)),
        format!("System.print(0{}.foo)", " + 1".repeat(20_000)),
    ];
    for last in ["true", "false"] {
        sources.push(format!("System.print({}{last})", "1 && ".repeat(5000)));
        sources.push(format!("System.print({}{last})", "null || ".repeat(5000)));
        sources.push(format!(
            "System.print({}{last})",
            "1 && null || ".repeat(3000)
        ));
    }
    let mut branches = String::new();
    for i in 0..3000 {
        write!(branches, "if (x == {i}) System.print(\"{i}\") else ").unwrap();
    }
    for x in [0, 1, 2999, 3000] {
        sources.push(format!("var x = {x}\n{branches}System.print(\"none\")"));
    }
    for run in [wren_core, wren_vm] {
        for source in &sources {
            if let Some(difference) = compare(run, source) {
                panic!("{}", &difference[difference.find("\n==>").unwrap()..]);
            }
        }
    }
}
