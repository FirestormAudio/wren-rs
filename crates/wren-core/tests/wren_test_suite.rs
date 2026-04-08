//! Wren Language Test Suite — C Backend
//!
//! Auto-generated `#[test]` functions that run `.wren` test files through the
//! C-backend VM (Rust frontend compiler → C VM executor) and validate
//! output/error expectations. Tests are generated from `test/language/`,
//! `test/core/`, `test/regression/`, `test/limit/`, `test/meta/`, and
//! `test/random/` directories.
//!
//! ## Annotation Format
//!
//! - `// expect: <text>` — stdout must contain this line (order-preserved)
//! - `// expect error` — compile error expected on this line
//! - `// expect error line <N>` — compile error expected on line N
//! - `// expect runtime error: <msg>` — runtime error with message
//! - `// skip: <reason>` — test is skipped
//! - `// nontest` — file is not a test

use std::sync::{Arc, Mutex};
use wren_core::vm::{CBackendError, CWrenVm};

/// The root directory of the Wren project (workspace root).
fn wren_root() -> std::path::PathBuf {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent() // crates/
        .and_then(|p| p.parent()) // project root
        .unwrap_or(manifest)
        .to_path_buf()
}

/// Return the effective root for module path computation given a test file.
///
/// Tests sourced from the upstream `ext/wren/` submodule were written to run
/// with `ext/wren/` as the root, so their expected error messages contain
/// paths like `./test/language/...`. For workspace-local tests the project
/// root is used instead, producing the same `./test/...` prefix.
fn effective_root(test_path: &str) -> std::path::PathBuf {
    let workspace = wren_root();
    let ext_wren = workspace.join("ext").join("wren");

    let abs = std::path::Path::new(test_path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::Path::new(test_path).to_path_buf());
    let ext_canon = ext_wren.canonicalize().unwrap_or(ext_wren.clone());

    if abs.starts_with(&ext_canon) {
        ext_wren
    } else {
        workspace
    }
}

/// Resolve a module import path relative to the importer's directory.
///
/// The returned canonical name uses forward slashes and is relative to `root`,
/// prefixed with `./` (e.g. `./test/language/module/simple_import/module`).
/// Bare module names (no `.` or `..` prefix) are returned unchanged — they may
/// be built-in modules like "random" or "meta".
fn resolve_module(
    root: &std::path::Path,
    test_file: &str,
    importer: &str,
    imported: &str,
) -> Option<String> {
    // Bare module names (not relative paths) are left unchanged so the C VM
    // can resolve them as built-in modules (meta, random, etc.).
    if !imported.starts_with('.') {
        return Some(imported.to_string());
    }

    // Determine the directory of the importer.
    let importer_dir = if importer.starts_with("./") || importer.starts_with("../") {
        let abs = root.join(importer.trim_start_matches("./"));
        abs.parent().unwrap_or(root).to_path_buf()
    } else {
        std::path::Path::new(test_file)
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf()
    };

    let resolved = importer_dir.join(imported);
    let canonical = normalise_path(&resolved);

    let rel = canonical.strip_prefix(root).unwrap_or(&canonical);
    let mut name = String::from("./");
    name.push_str(&rel.to_string_lossy().replace('\\', "/"));

    if name.to_ascii_lowercase().ends_with(".wren") {
        name.truncate(name.len() - 5);
    }
    Some(name)
}

/// Poor-man's path normalisation (no symlink resolution).
fn normalise_path(p: &std::path::Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for component in p.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Load a module's source from disk given a resolved module name.
fn load_module(root: &std::path::Path, name: &str) -> Option<String> {
    let rel = name.trim_start_matches("./");
    let path = root.join(rel).with_extension("wren");
    std::fs::read_to_string(&path).ok()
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

/// Run a single `.wren` test file and validate expectations.
fn run_wren_test(path: &str) {
    let source = std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!("Could not read test file {path}: {e}");
    });

    let expectations = parse_expectations(&source);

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

    // Set up module resolution relative to the test file's directory.
    let test_file_owned = path.to_string();
    let resolver_test_file = test_file_owned.clone();

    let root = effective_root(path);
    let root_for_resolve = root.clone();
    let root_for_load = root.clone();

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
        move |importer: &str, imported: &str| {
            resolve_module(&root_for_resolve, &resolver_test_file, importer, imported)
        },
        move |name: &str| load_module(&root_for_load, name),
    );

    // Derive module name from file path — use a canonical name relative to the
    // effective root so that error messages match the expected paths.
    let abs_path = std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::Path::new(path).to_path_buf());
    let root_canon = root.canonicalize().unwrap_or(root.clone());
    let module_name = if let Ok(rel) = abs_path.strip_prefix(&root_canon) {
        let s = rel.with_extension("").to_string_lossy().replace('\\', "/");
        format!("./{s}")
    } else {
        std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("test")
            .to_string()
    };

    let result = vm.interpret(&module_name, &source);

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

        if let Err(CBackendError::CompileError {
            diagnostics,
            source: compile_source,
            ..
        }) = &result
        {
            let actual_lines: Vec<usize> = diagnostics
                .iter()
                .map(|d| d.span.start_line_col(compile_source).0)
                .collect();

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
            if let Err(CBackendError::RuntimeError(message)) = &result {
                let expected_msg = runtime_expectations[0].0;
                assert!(
                    message.contains(expected_msg),
                    "[{path}] Runtime error message mismatch.\n  Expected to contain: '{expected_msg}'\n  Got: '{message}'"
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
                    &*captured
                );
            }
        }
    }

    // Note: GC verification is skipped for the C backend — the C VM
    // manages its own GC and we don't have Rust-level access to it.
}

// Include the auto-generated test functions
include!(concat!(env!("OUT_DIR"), "/wren_test_suite.rs"));
