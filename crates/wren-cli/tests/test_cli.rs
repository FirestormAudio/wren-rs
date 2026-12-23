//! Integration tests for the Wren CLI binary.
//!
//! Uses `assert_cmd` to run the `wren` binary and check exit codes and output.

use assert_cmd::cargo::cargo_bin_cmd;
use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

/// Helper: create a temp .wren file with the given source and return (dir, path).
fn wren_file(source: &str) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.wren");
    fs::write(&path, source).unwrap();
    (dir, path)
}

// ============================================================================
// Usage / Arguments
// ============================================================================

#[test]
fn test_no_args_launches_repl() {
    // With no arguments the binary starts an interactive REPL.  We can't
    // drive the REPL interactively in a unit test, but we can at least
    // verify it does NOT exit immediately with a non-zero code when stdin
    // is a pipe (the REPL should read EOF and exit 0).
    cargo_bin_cmd!("wren").assert().success();
}

// ============================================================================
// Successful Execution
// ============================================================================

#[test]
fn test_hello_world() {
    let (_dir, path) = wren_file(r#"System.print("Hello, World!")"#);
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("Hello, World!"));
}

#[test]
fn test_arithmetic() {
    let (_dir, path) = wren_file("System.print(2 + 3 * 4)");
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("14"));
}

#[test]
fn test_empty_script() {
    let (_dir, path) = wren_file("");
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success();
}

#[test]
fn test_variables() {
    let (_dir, path) = wren_file(
        r"
var x = 10
var y = 20
System.print(x + y)
",
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("30"));
}

#[test]
fn test_class_definition() {
    let (_dir, path) = wren_file(
        r#"
class Greeter {
    construct new(name) {
        _name = name
    }
    greet() {
        System.print("Hello, %(_name)!")
    }
}
var g = Greeter.new("Wren")
g.greet()
"#,
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("Hello, Wren!"));
}

// ============================================================================
// Error Handling
// ============================================================================

#[test]
fn test_compile_error_exits_65() {
    let (_dir, path) = wren_file("var x = +++");
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .failure()
        .code(65);
}

#[test]
fn test_runtime_error_exits_70() {
    let (_dir, path) = wren_file(r#"Fiber.abort("test error")"#);
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .failure()
        .code(70);
}

#[test]
fn test_nonexistent_file_exits_66() {
    cargo_bin_cmd!("wren")
        .arg("nonexistent_file_that_does_not_exist.wren")
        .assert()
        .failure()
        .code(66)
        .stderr(predicate::str::contains("Could not read file"));
}

// ============================================================================
// Module Imports
// ============================================================================

#[test]
#[cfg_attr(
    target_os = "windows",
    ignore = "Windows path normalization issue with relative imports"
)]
fn test_relative_import() {
    let dir = TempDir::new().unwrap();

    // Create the imported module
    let helper_path = dir.path().join("helper.wren");
    fs::write(
        &helper_path,
        r#"
class Helper {
    static greet() {
        System.print("from helper")
    }
}
"#,
    )
    .unwrap();

    // Create the main script that imports the helper
    let main_path = dir.path().join("main.wren");
    fs::write(
        &main_path,
        r#"
import "./helper" for Helper
Helper.greet()
"#,
    )
    .unwrap();

    cargo_bin_cmd!("wren")
        .arg(main_path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("from helper"));
}

// ============================================================================
// Control Flow
// ============================================================================

#[test]
fn test_if_else() {
    let (_dir, path) = wren_file(
        r#"
var x = 10
if (x > 5) {
    System.print("big")
} else {
    System.print("small")
}
"#,
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("big"));
}

#[test]
fn test_while_loop() {
    let (_dir, path) = wren_file(
        r"
var sum = 0
var i = 1
while (i <= 5) {
    sum = sum + i
    i = i + 1
}
System.print(sum)
",
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("15"));
}

#[test]
fn test_for_loop() {
    let (_dir, path) = wren_file(
        r"
var sum = 0
for (i in 1..5) {
    sum = sum + i
}
System.print(sum)
",
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("15"));
}

// ============================================================================
// Collections
// ============================================================================

#[test]
fn test_list_basics() {
    let (_dir, path) = wren_file(
        r"
var list = [1, 2, 3]
System.print(list.count)
System.print(list[1])
",
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("3"))
        .stdout(predicate::str::contains("2"));
}

#[test]
fn test_map_basics() {
    let (_dir, path) = wren_file(
        r#"
var map = {"a": 1, "b": 2}
System.print(map.count)
System.print(map["a"])
"#,
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("2"))
        .stdout(predicate::str::contains("1"));
}

// ============================================================================
// Closures and Functions
// ============================================================================

#[test]
fn test_closure() {
    let (_dir, path) = wren_file(
        r"
var makeClosure = Fn.new {|x|
    return Fn.new {|y| x + y }
}
var addFive = makeClosure.call(5)
System.print(addFive.call(3))
",
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("8"));
}

// ============================================================================
// Fiber
// ============================================================================

#[test]
fn test_fiber_basic() {
    let (_dir, path) = wren_file(
        r#"
var fiber = Fiber.new {
    System.print("fiber ran")
}
fiber.call()
"#,
    );
    cargo_bin_cmd!("wren")
        .arg(path.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("fiber ran"));
}

/// Two ways of importing the same file load it once, and the current directory
/// does not matter.
#[test]
fn test_imports_do_not_depend_on_the_current_directory() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("app/lib")).unwrap();
    fs::write(
        dir.path().join("app/main.wren"),
        "import \"lib/a\"\nimport \"./lib/../shared\"\nimport \"random\" for Random\n",
    )
    .unwrap();
    fs::write(dir.path().join("app/lib/a.wren"), "import \"shared\"\n").unwrap();
    fs::write(
        dir.path().join("app/shared.wren"),
        "System.print(\"shared\")",
    )
    .unwrap();
    for (directory, script) in [(".", "app/main.wren"), ("app/lib", "../main.wren")] {
        cargo_bin_cmd!("wren")
            .current_dir(dir.path().join(directory))
            .arg(script)
            .assert()
            .success()
            .stdout("shared\n");
    }
}

#[test]
fn test_compile_error_in_import_is_shown() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("main.wren"), "import \"./broken\"").unwrap();
    fs::write(dir.path().join("broken.wren"), "var = 1").unwrap();
    cargo_bin_cmd!("wren")
        .arg(dir.path().join("main.wren"))
        .assert()
        .code(70)
        .stderr(predicate::str::contains("broken:1:"))
        .stderr(predicate::str::contains("Could not compile module"));
}
