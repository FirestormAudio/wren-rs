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
//! `unsupported.txt` lists tests that need what the VM doesn't have yet. They
//! have to fail, so that the list stays correct. To write it again, run this with
//! `UPDATE_UNSUPPORTED=1`. That removes the tests that pass, and adds those that
//! fail and use a feature that [`missing_feature`] finds. Others that fail are
//! bugs, unless they are added to the list by hand.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use libtest_mimic::{Arguments, Failed, Trial};
use wren_syntax::{
    modules, parse, visitor, Attribute, ClassDecl, Expr, ExprKind, MethodDef, SyntaxVisitor,
};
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
            find_files(root, &format!("test/{category}"), &mut files);
        }
    }
    let tests: Vec<_> = files
        .into_iter()
        .filter_map(|(name, path)| Test::new(name, &path))
        .collect();

    let list = crate_directory.join("tests/unsupported.txt");
    let mut unsupported = read_list(&std::fs::read_to_string(&list).unwrap_or_default());
    if std::env::var_os("UPDATE_UNSUPPORTED").is_some() {
        std::fs::write(list, update_list(&tests, &unsupported)).unwrap();
        return ExitCode::SUCCESS;
    }

    let mut trials: Vec<_> = tests
        .into_iter()
        .map(|test| {
            let reason = unsupported.remove(&test.name);
            test.into_trial(reason)
        })
        .collect();
    trials.push(Trial::test("unsupported.txt has only tests", move || {
        if unsupported.is_empty() {
            return Ok(());
        }
        let names: Vec<_> = unsupported.into_keys().collect();
        Err(format!("there is no test {}", names.join(", ")).into())
    }));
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

/// The reasons in the list, by the name of the test.
fn read_list(list: &str) -> BTreeMap<String, String> {
    let lines = list.lines().filter(|line| !line.starts_with('#'));
    lines
        .map(|line| {
            let (name, reason) = line.split_once(": ").expect("a line without a reason");
            (name.to_string(), reason.to_string())
        })
        .collect()
}

fn update_list(tests: &[Test], old: &BTreeMap<String, String>) -> String {
    let mut list =
        String::from("# Tests of what the VM doesn't support yet. See wren_test_suite.rs.\n");
    let (mut passed, mut listed, mut bugs) = (0, 0, 0);
    for test in tests.iter().filter(|test| !test.is_skipped) {
        let Err(failure) = test.run() else {
            passed += 1;
            continue;
        };
        let compiles = test.expected.compile_errors.is_empty();
        let feature = compiles.then(|| missing_feature(&test.source)).flatten();
        let reason = feature.or(old.get(&test.name).map(String::as_str));
        if let Some(reason) = reason {
            listed += 1;
            writeln!(list, "{}: {reason}", test.name).unwrap();
        } else {
            bugs += 1;
            println!("{} fails:\n  {}", test.name, failure.replace('\n', "\n  "));
        }
    }
    println!("{passed} pass, {listed} are listed as unsupported, {bugs} others fail");
    list
}

/// The first feature in the source code that the VM doesn't support yet.
fn missing_feature(source: &str) -> Option<&'static str> {
    #[derive(Default)]
    struct Features(Option<&'static str>);

    impl Features {
        fn add(&mut self, feature: &'static str) {
            self.0.get_or_insert(feature);
        }
    }

    impl SyntaxVisitor for Features {
        fn visit_expr(&mut self, expr: &Expr) {
            match &expr.kind {
                ExprKind::Map(_) => self.add("maps"),
                ExprKind::Variable(name) if name == "Map" => self.add("maps"),
                ExprKind::DotCall {
                    receiver, method, ..
                } => match &receiver.kind {
                    ExprKind::Variable(name) if name == "Fiber" && method != "abort" => {
                        self.add("fibers");
                    }
                    _ if method == "attributes" => self.add("attributes"),
                    _ => (),
                },
                _ => (),
            }
            visitor::walk_expr(self, expr);
        }

        fn visit_attribute(&mut self, attribute: &Attribute) {
            if attribute.is_runtime {
                self.add("attributes");
            }
        }

        fn visit_class(&mut self, class: &ClassDecl) {
            if class.is_foreign {
                self.add("foreign classes");
            }
            visitor::walk_class(self, class);
        }

        fn visit_method(&mut self, method: &MethodDef) {
            if method.is_foreign {
                self.add("foreign methods");
            }
            visitor::walk_method(self, method);
        }
    }

    let mut features = Features::default();
    features.visit_module(&parse(source).module);
    features.0
}

struct Test {
    name: String,
    source: Arc<str>,
    /// The directory that the name is relative to.
    root: PathBuf,
    is_skipped: bool,
    expected: Expected,
}

#[derive(Default)]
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
            (Err(Error::Runtime(error)), None) => return Err(error.to_string()),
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

    fn into_trial(self, unsupported: Option<String>) -> Trial {
        let (name, is_skipped) = (self.name.clone(), self.is_skipped);
        let kind = unsupported.clone().unwrap_or_default();
        let trial = Trial::test(name, move || match (self.run(), unsupported) {
            (Ok(()), None) | (Err(_), Some(_)) => Ok(()),
            (Err(failure), None) => Err(failure.into()),
            (Ok(()), Some(_)) => Err(Failed::from(
                "this passes now. Remove it from unsupported.txt, or run this with \
                 UPDATE_UNSUPPORTED=1",
            )),
        });
        trial.with_kind(kind).with_ignored_flag(is_skipped)
    }

    /// Run the test in a thread, which is left behind if it takes too long.
    fn run(&self) -> Result<(), String> {
        let (sender, receiver) = mpsc::channel();
        let (source, root) = (self.source.clone(), self.root.clone());
        let module = format!("./{}", self.name.trim_end_matches(".wren"));
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(|| interpret(&module, &source, root));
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
fn interpret(module: &str, source: &str, root: PathBuf) -> (String, Result<(), Error>) {
    let output = Rc::new(RefCell::new(Vec::new()));
    let written = output.clone();
    let mut vm = Vm::new(Config {
        write: Box::new(move |text| written.borrow_mut().extend_from_slice(text)),
        // Errors mention other names as they are in the import.
        resolve_module: Box::new(|importer, name| {
            Some(if modules::is_relative(name) {
                modules::resolve_import(importer, importer, name)
            } else {
                name.into()
            })
        }),
        load_module: Box::new(move |name| {
            std::fs::read_to_string(root.join(modules::module_file(name))).ok()
        }),
        // A script that never stops should not use up all memory before the timeout.
        max_heap_size: 1 << 30,
        ..Config::default()
    });
    let result = vm.interpret(module, source);
    let output = String::from_utf8_lossy(&output.borrow()).into_owned();
    (output, result)
}
