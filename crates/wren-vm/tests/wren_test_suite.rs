//! Runs the `.wren` files in the test directories of upstream and of this
//! repository, and compares what they do with the expectations in their comments.
//! These are the same as for upstream's `util/test.py`:
//!
//! - `// expect: <text>`: prints this line
//! - `// expect error`: does not compile because of this line
//! - `// expect error line <N>`: does not compile because of line N
//! - `// expect runtime error: <message>`: this line fails with this message
//! - `// expect handled runtime error: <message>`: the same, but the script goes on
//! - `// skip: <reason>`: the test is ignored
//! - `// nontest`: the file is only used by others
//!
//! With the features `budget` and `debugger`, each test also runs with these.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use libtest_mimic::{Arguments, Trial};
use wren_syntax::modules;
use wren_vm::{Config, Error, Vm};

/// The parts of the test directories that this runs.
const CATEGORIES: [&str; 6] = ["core", "language", "limit", "meta", "random", "regression"];

/// Generous, because debug builds are slow.
const TIMEOUT: Duration = Duration::from_secs(20);

fn main() -> ExitCode {
    let arguments = Arguments::from_args();
    let crate_directory = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_directory.join("../..");
    let upstream = workspace.join("ext/wren");
    assert!(
        upstream.join("test").exists(),
        "the ext/wren submodule is missing. Run: git submodule update --init"
    );
    // The message goes to the result of the test instead.
    std::panic::set_hook(Box::new(|panic| {
        PANIC.with_borrow_mut(|message| *message = panic.to_string());
    }));

    // Files in this repository replace the ones from upstream with the same path.
    let mut files = BTreeMap::new();
    for root in [&upstream, &workspace] {
        for category in CATEGORIES {
            // These test modules that are optional.
            if category == "meta" && cfg!(not(feature = "meta"))
                || category == "random" && cfg!(not(feature = "random"))
            {
                continue;
            }
            find_files(root, &format!("test/{category}"), &mut files);
        }
    }
    let tests: Vec<_> = files
        .into_iter()
        .filter_map(|(name, path)| Test::new(name, &path))
        .collect();

    let modes = [
        Mode::Normal,
        #[cfg(feature = "budget")]
        Mode::Budget,
        #[cfg(feature = "debugger")]
        Mode::Debugger,
    ];
    let trials = modes.iter().flat_map(|&mode| {
        let tests = tests.iter();
        tests.map(move |test| test.clone().into_trial(mode))
    });
    let trials = trials.collect();
    libtest_mimic::run(&arguments, trials).exit_code()
}

/// Add all `.wren` files in `directory` of `root`, by their path in `root`.
fn find_files(root: &Path, directory: &str, files: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root.join(directory)) else {
        return;
    };
    for entry in entries {
        let entry = entry.unwrap();
        let name = format!("{directory}/{}", entry.file_name().to_str().unwrap());
        if entry.file_type().unwrap().is_dir() {
            find_files(root, &name, files);
        } else if entry.path().extension().is_some_and(|e| e == "wren") {
            files.insert(name, entry.path());
        }
    }
}

/// What a test runs with.
#[derive(Clone, Copy)]
enum Mode {
    Normal,
    /// One that is large enough.
    #[cfg(feature = "budget")]
    Budget,
    /// One that looks at everything in each line.
    #[cfg(feature = "debugger")]
    Debugger,
}

impl Mode {
    fn prepare(self, _vm: &mut Vm) {
        match self {
            Self::Normal => {}
            #[cfg(feature = "budget")]
            Self::Budget => _vm.set_budget(Some(u64::MAX)),
            #[cfg(feature = "debugger")]
            Self::Debugger => _vm.attach_debugger(Box::new(Looker::default())),
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Normal => "",
            #[cfg(feature = "budget")]
            Self::Budget => " with a budget",
            #[cfg(feature = "debugger")]
            Self::Debugger => " with a debugger",
        }
    }
}

#[cfg(feature = "debugger")]
#[derive(Default)]
struct Looker {
    events: usize,
}

#[cfg(feature = "debugger")]
impl wren_vm::debugger::Debugger for Looker {
    fn event(
        &mut self,
        event: wren_vm::debugger::Event,
        paused: &wren_vm::debugger::Paused<'_>,
    ) -> wren_vm::debugger::Flow {
        use wren_vm::debugger::{Event, Flow};

        assert_eq!(
            paused.error().is_some(),
            matches!(event, Event::Error { .. })
        );
        self.events += 1;
        // Long loops would take too long otherwise.
        if self.events < 1000 || self.events.is_multiple_of(1000) {
            for frame in paused.fibers().take(5).flat_map(|it| it.frames().take(5)) {
                assert!(!frame.module().is_empty() && !frame.function().is_empty());
                let variables = frame.locals().chain(frame.upvalues());
                for (name, value) in variables.chain([("this", frame.receiver())]) {
                    assert!(!name.is_empty() && !paused.class_name(value).is_empty());
                    for (_, value) in paused.fields(value) {
                        assert!(!format!("{value:?}").is_empty());
                    }
                }
                assert!(frame.module_variables().count() > 10);
            }
        }
        let flows = [
            Flow::Pass,
            Flow::Continue,
            Flow::StepIn,
            Flow::StepOver,
            Flow::StepOut,
        ];
        flows[self.events % flows.len()]
    }
}

#[derive(Clone)]
struct Test {
    name: String,
    source: Arc<str>,
    /// The directory that the name is relative to.
    root: PathBuf,
    is_skipped: bool,
    expected: Expected,
}

#[derive(Clone, Default)]
struct Expected {
    output: Vec<String>,
    /// The lines with compile errors, in order.
    compile_errors: Vec<usize>,
    /// The line and the message.
    runtime_error: Option<(u32, String)>,
}

impl Expected {
    fn new(source: &str) -> Self {
        let mut expected = Self::default();
        for (line, number) in source.split('\n').zip(1..) {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let after = |pattern| line.split_once(pattern).map(|(_, rest)| rest);
            if let Some(text) = after("// expect:") {
                let text = text.strip_prefix(' ').unwrap_or(text);
                expected.output.push(text.to_string());
            }
            if let Some(number) = after("// expect error line ") {
                expected.compile_errors.push(number.trim().parse().unwrap());
            } else if after("// expect error").is_some() {
                expected.compile_errors.push(number);
            }
            if let Some(message) = after("// expect runtime error: ") {
                expected.runtime_error = Some((number as u32, message.to_string()));
            }
        }
        expected.compile_errors.sort_unstable();
        expected.compile_errors.dedup();
        expected
    }

    fn check(&self, output: &str, result: Result<(), Error>) -> Result<(), String> {
        match (result, &self.runtime_error) {
            (Err(Error::Compile(error)), _) => {
                let diagnostics = error.diagnostics.iter();
                let lines: Vec<_> = diagnostics.map(|d| error.line(d)).collect();
                let expected = &self.compile_errors;
                // One mistake can cause more errors than in upstream.
                if expected.is_empty() || !expected.iter().all(|line| lines.contains(line)) {
                    return Err(format!(
                        "expected errors in lines {expected:?}, got:\n{error}"
                    ));
                }
            }
            (Err(Error::Runtime(error)), Some((line, message))) => {
                // The error can be in a built-in method that the test calls.
                let mut trace = error.trace.iter();
                let found = trace.find(|frame| frame.module.starts_with("./test/"));
                if error.message != *message || found.is_none_or(|frame| frame.line != *line) {
                    return Err(format!(
                        "expected in line {line}:\n{message}\ngot:\n{error}"
                    ));
                }
            }
            (Err(error), _) => return Err(error.to_string()),
            (Ok(()), None) if self.compile_errors.is_empty() => (),
            (Ok(()), _) => return Err("an error was expected".into()),
        }

        let expected = &self.output;
        let output = output.replace("\r\n", "\n");
        let output: Vec<_> = output.split_terminator('\n').collect();
        let same = output.iter().zip(expected).take_while(|(a, b)| a == b);
        let same = same.count();
        if same < output.len().max(expected.len()) {
            return Err(format!(
                "wrong output in line {}\nexpected: {:?}\ngot:      {:?}",
                same + 1,
                expected.get(same),
                output.get(same)
            ));
        }
        Ok(())
    }
}

thread_local! {
    static PANIC: RefCell<String> = const { RefCell::new(String::new()) };
}

impl Test {
    /// The test for a file, or nothing if it is only used by others.
    fn new(name: String, path: &Path) -> Option<Self> {
        // Some files have invalid UTF-8, found by fuzzing. Those bytes are replaced
        // by a character that is not valid in Wren code either.
        let source = std::fs::read(path).unwrap();
        let source: Arc<str> = String::from_utf8_lossy(&source).into();
        if source.contains("// nontest") {
            return None;
        }
        let depth = Path::new(&name).components().count();
        Some(Self {
            name,
            root: path.ancestors().nth(depth)?.into(),
            is_skipped: source.contains("// skip:"),
            expected: Expected::new(&source),
            source,
        })
    }

    fn into_trial(self, mode: Mode) -> Trial {
        let (name, is_skipped) = (self.name.clone() + mode.suffix(), self.is_skipped);
        Trial::test(name, move || Ok(self.run(mode)?)).with_ignored_flag(is_skipped)
    }

    /// Run the test in a thread, which is left behind if it takes too long.
    fn run(&self, mode: Mode) -> Result<(), String> {
        let (sender, receiver) = mpsc::channel();
        let (source, root) = (self.source.clone(), self.root.clone());
        let module = format!("./{}", self.name.trim_end_matches(".wren"));
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(|| interpret(&module, &source, root, mode));
            let outcome = outcome.map_err(|_| PANIC.take());
            // Nobody listens after the timeout.
            drop(sender.send(outcome));
        });
        let Ok(outcome) = receiver.recv_timeout(TIMEOUT) else {
            return Err(format!("no result after {TIMEOUT:?}"));
        };
        let (output, result) = outcome?;
        self.expected.check(&output, result)
    }
}

/// What a script prints, and how it ends.
fn interpret(module: &str, source: &str, root: PathBuf, mode: Mode) -> (String, Result<(), Error>) {
    let output = Rc::new(RefCell::new(Vec::new()));
    let written = output.clone();
    let mut vm = Vm::new(Config {
        write: Box::new(move |text| written.borrow_mut().extend_from_slice(text)),
        // Errors mention other names as they are in the import.
        resolve_module: Some(Box::new(|importer, name| {
            Some(if modules::is_relative(name) {
                modules::resolve_import(importer, importer, name)
            } else {
                name.into()
            })
        })),
        load_module: Some(Box::new(move |name| {
            std::fs::read_to_string(root.join(modules::module_file(name))).ok()
        })),
        // A script that never stops should not use up all memory before the timeout.
        max_heap_size: 1 << 30,
        ..Config::default()
    });
    mode.prepare(&mut vm);
    let result = vm.interpret(module, source);
    let output = String::from_utf8_lossy(&output.borrow()).into_owned();
    (output, result)
}
