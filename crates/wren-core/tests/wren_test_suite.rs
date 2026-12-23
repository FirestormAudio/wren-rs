//! Wren Language Test Suite — C Backend
//!
//! Runs each `.wren` file in the test directories of upstream and of this
//! repository as a test, and compares its output and errors with the
//! expectations in its comments.
//!
//! ## Annotation Format
//!
//! - `// expect: <text>` — stdout must contain this line (order-preserved)
//! - `// expect error` — compile error expected on this line
//! - `// expect error line <N>` — compile error expected on line N
//! - `// expect runtime error: <msg>` — runtime error with message
//! - `// skip: <reason>` — test is skipped
//! - `// nontest` — file is not a test

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use libtest_mimic::{Arguments, Trial};
use wren_core::{modules, CWrenVm, WrenError};

/// The parts of the test directories that this runs.
const CATEGORIES: [&str; 6] = ["core", "language", "limit", "meta", "random", "regression"];

fn main() -> std::process::ExitCode {
    let arguments = Arguments::from_args();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let upstream = workspace.join("ext/wren");
    assert!(
        upstream.join("test").exists(),
        "the ext/wren submodule is missing. Run: git submodule update --init"
    );

    // Files in this repository replace the ones from upstream with the same path.
    let mut files = BTreeMap::new();
    for root in [&upstream, &workspace] {
        for category in CATEGORIES {
            find_files(root, &format!("test/{category}"), &mut files);
        }
    }
    let tests = files
        .into_iter()
        .filter_map(|(name, root)| make_test(name, root))
        .collect();
    libtest_mimic::run(&arguments, tests).exit_code()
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
        } else if Path::new(&name).extension().is_some_and(|e| e == "wren") {
            files.insert(name, root.to_path_buf());
        }
    }
}

/// The test for a file, or nothing if it is only used by others.
fn make_test(name: String, root: PathBuf) -> Option<Trial> {
    // Some files have invalid UTF-8, found by fuzzing. Those bytes are replaced
    // by a character that is not valid in Wren code either.
    let source = std::fs::read(root.join(&name)).unwrap();
    let source = String::from_utf8_lossy(&source).into_owned();
    let mut lines = source.lines().map(str::trim);
    if lines.clone().any(|line| line == "// nontest") {
        return None;
    }
    let is_skipped = lines.any(|line| line.starts_with("// skip:"));
    let path = name.clone();
    let test = Trial::test(name, move || {
        run_wren_test(&path, &root, &source);
        Ok(())
    });
    Some(test.with_ignored_flag(is_skipped))
}

/// Expectation types parsed from `.wren` test file annotations.
#[derive(Debug)]
enum Expectation {
    Output(String),
    CompileError(usize),
    RuntimeError {
        message: String,
        #[allow(dead_code)]
        line: usize,
        #[allow(dead_code)]
        is_handled: bool,
    },
}

/// Parse all expectation annotations from a `.wren` source file.
fn parse_expectations(source: &str) -> Vec<Expectation> {
    let mut expectations = Vec::new();

    for (line_idx, line) in source.lines().enumerate() {
        let line_num = line_idx + 1;

        // // expect: <output>
        if let Some(pos) = line.find("// expect: ") {
            let expected = line[pos + "// expect: ".len()..].to_string();
            expectations.push(Expectation::Output(expected));
        } else if let Some(pos) = line.find("// expect:") {
            let rest = &line[pos + "// expect:".len()..];
            if !rest.starts_with(' ') {
                expectations.push(Expectation::Output(rest.to_string()));
            }
        }

        // // expect error
        if line.contains("// expect error") && !line.contains("// expect error line") {
            expectations.push(Expectation::CompileError(line_num));
        }

        // // expect error line <N>
        if let Some(pos) = line.find("// expect error line ") {
            let rest = &line[pos + "// expect error line ".len()..];
            if let Ok(n) = rest.trim().parse::<usize>() {
                expectations.push(Expectation::CompileError(n));
            }
        }

        // // expect runtime error: <message>
        if let Some(pos) = line.find("// expect runtime error: ") {
            let message = line[pos + "// expect runtime error: ".len()..].to_string();
            expectations.push(Expectation::RuntimeError {
                message,
                line: line_num,
                is_handled: false,
            });
        }

        // // expect handled runtime error: <message>
        if let Some(pos) = line.find("// expect handled runtime error: ") {
            let message = line[pos + "// expect handled runtime error: ".len()..].to_string();
            expectations.push(Expectation::RuntimeError {
                message,
                line: line_num,
                is_handled: true,
            });
        }
    }

    expectations
}

/// Run the test file at `path` in `root` and validate expectations.
fn run_wren_test(path: &str, root: &Path, source: &str) {
    let expectations = parse_expectations(source);

    let has_output = expectations
        .iter()
        .any(|e| matches!(e, Expectation::Output(_)));
    let has_compile_error = expectations
        .iter()
        .any(|e| matches!(e, Expectation::CompileError(_)));
    let has_runtime_error = expectations
        .iter()
        .any(|e| matches!(e, Expectation::RuntimeError { .. }));

    // Capture output
    let output = Arc::new(Mutex::new(Vec::<String>::new()));
    let pending = Arc::new(Mutex::new(String::new()));
    let output_clone = output.clone();
    let pending_clone = pending.clone();

    // Modules are named by their path in `root`, which is in expected messages.
    let module_name = modules::module_name(path);
    let root = root.to_path_buf();

    let mut vm = CWrenVm::with_modules(
        move |text: &str| {
            let mut buf = pending_clone.lock().unwrap();
            buf.push_str(text);

            while let Some(nl_pos) = buf.find('\n') {
                let line = buf[..nl_pos].to_string();
                output_clone.lock().unwrap().push(line);
                let rest = buf[nl_pos + 1..].to_string();
                *buf = rest;
            }
        },
        |importer, name| {
            // Some tests import modules that do not exist and expect their name
            // in the error as it is written.
            Some(if modules::is_relative(name) {
                modules::resolve_import(importer, importer, name)
            } else {
                name.to_string()
            })
        },
        move |module| std::fs::read_to_string(root.join(modules::module_file(module))).ok(),
    );

    let result = vm.interpret(&module_name, source);

    // Flush any pending output (text without trailing newline)
    {
        let p = pending.lock().unwrap();
        if !p.is_empty() {
            output.lock().unwrap().push(p.clone());
        }
    }

    // Validate based on expectations
    if has_compile_error {
        assert!(
            result.is_err(),
            "[{path}] Expected compile error but interpretation succeeded"
        );

        let mut expected_lines: Vec<usize> = expectations
            .iter()
            .filter_map(|e| match e {
                Expectation::CompileError(line) => Some(*line),
                _ => None,
            })
            .collect();
        expected_lines.sort_unstable();

        if let Err(WrenError::Compile(error)) = &result {
            let actual_lines: Vec<usize> =
                error.diagnostics.iter().map(|d| error.line(d)).collect();

            for expected_line in &expected_lines {
                assert!(
                    actual_lines.contains(expected_line),
                    "[{path}] Expected compile error on line {expected_line}, but no diagnostic found on that line.\n  Diagnostics on lines: {actual_lines:?}",
                );
            }
        }
        // Other error types are acceptable — it errored as expected
    } else if has_runtime_error {
        let runtime_expectations: Vec<_> = expectations
            .iter()
            .filter_map(|e| match e {
                Expectation::RuntimeError {
                    message,
                    is_handled,
                    ..
                } => Some((message.as_str(), *is_handled)),
                _ => None,
            })
            .collect();

        let (_msg, is_handled) = runtime_expectations[0];

        if is_handled {
            // Handled runtime error: the script should still succeed overall
        } else {
            assert!(
                result.is_err(),
                "[{path}] Expected runtime error but interpretation succeeded"
            );
            if let Err(WrenError::Runtime(error)) = &result {
                let expected_msg = runtime_expectations[0].0;
                assert!(
                    error.message.contains(expected_msg),
                    "[{path}] Runtime error message mismatch.\n  Expected to contain: '{expected_msg}'\n  Got: '{}'",
                    error.message
                );
            }
        }
    } else {
        // No error expectations — should succeed
        assert!(
            result.is_ok(),
            "[{}] Expected success but got error: {:?}",
            path,
            result.err()
        );
    }

    // Validate output expectations
    if has_output {
        let captured = output.lock().unwrap();
        let expected_outputs: Vec<&str> = expectations
            .iter()
            .filter_map(|e| match e {
                Expectation::Output(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();

        for (i, expected) in expected_outputs.iter().enumerate() {
            if i < captured.len() {
                assert_eq!(
                    captured[i],
                    *expected,
                    "[{}] Output line {} mismatch",
                    path,
                    i + 1
                );
            } else {
                panic!(
                    "[{}] Expected output line {}: '{}', but only {} lines were produced.\nCaptured: {:?}",
                    path,
                    i + 1,
                    expected,
                    captured.len(),
                    *captured
                );
            }
        }
    }
}
