//! Both VMs print the same, and end with the same exit code.

use super::*;

/// The exit code and what is printed with each VM.
fn run_both(files: &[(&str, &str)], arguments: &[&str], input: &str) -> String {
    let dir = TempDir::new().unwrap();
    for (name, source) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    let [c, rust] = ["c", "rust"].map(|vm| {
        let mut command = cargo_bin_cmd!("wren");
        let output = command
            .args(["--vm", vm])
            .args(arguments)
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("RUST_LOG", "error")
            .write_stdin(input)
            .output()
            .unwrap();
        format!(
            "{:?}\n{}\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    // The log has timestamps.
    let without_time = |text: &str| {
        let lines = text.lines().map(|line| match line.split_once("Z ERROR") {
            Some(_) => "[time ERROR]",
            None => line,
        });
        lines.collect::<Vec<_>>().join("\n")
    };
    assert_eq!(without_time(&c), without_time(&rust));
    c
}

#[test]
fn scripts() {
    let run = |source: &str| {
        let files = [
            ("main.wren", source),
            (
                "lib/a.wren",
                "import \"./b\" for B\nimport \"c\" for C\nvar A = B + C",
            ),
            ("lib/b.wren", "var B = 1"),
            ("c.wren", "var C = 2"),
            ("broken.wren", "var x = 1\nvar y = +"),
            ("fails.wren", "class F {\n  static f() { 1.foo }\n}\nF.f()"),
        ];
        run_both(&files, &["main.wren"], "")
    };
    for (source, code, text) in [
        ("import \"lib/a\" for A\nSystem.print(A)", 0, "3\n"),
        ("var x = 1 +\nvar", 65, "Error"),
        ("import \"broken\"", 70, "Could not compile module"),
        ("import \"fails\"", 70, "Num does not implement 'foo'."),
        ("import \"nothing\"", 70, "Could not load module"),
        (
            "Fiber.new { [1].map {|x| x.foo }.toList }.call()",
            70,
            "in <block>",
        ),
        ("Fiber.abort([1])", 70, ""),
        ("Fiber.yield(1)\nSystem.print(2)", 0, ""),
        ("import \"meta\" for Meta\nMeta.eval(\"var x = \")", 70, ""),
        (
            "import \"meta\" for Meta\nSystem.print(Meta.compile(\"1 +\"))",
            0,
            "null",
        ),
        ("System.print(\"a\\xffb ä\")", 0, "a"),
    ] {
        let result = run(source);
        assert!(result.starts_with(&format!("Some({code})\n")), "{result}");
        assert!(result.contains(text), "{result}");
    }
}

#[test]
fn sessions() {
    let input = "var x = 2
x + 3
\"text\"
class A {
  construct new() { _a = [1, 2] }
  a { _a }
}
A.new().a
A.new().b
var = 1
x = = 2
Fiber.abort(\"no\")
import \"module\" for M
M
import \"broken\"
:load module.wren
:load broken.wren
inspect.call({1: 2})
:help
:nothing
:quit
";
    let files = [
        ("module.wren", "var M = \"m\""),
        ("broken.wren", "var\n1\n2\n3\n4"),
    ];
    let result = run_both(&files, &[], input);
    for text in [
        "5",
        "[1, 2]",
        "A does not implement 'b'.",
        "Compile error",
        "(Map{1}) {1: 2}",
    ] {
        assert!(result.contains(text), "{text} is not in {result}");
    }
}

#[test]
fn usage() {
    assert!(run_both(&[], &["--help"], "").starts_with("Some(0)\nUsage: wren"));
    assert!(run_both(&[], &["--fast"], "").starts_with("Some(64)\n"));
    let result = cargo_bin_cmd!("wren").args(["--vm", "java"]).assert();
    result
        .code(64)
        .stderr(predicate::str::contains("unknown VM 'java'"));
}

/// The C VM only fails when there is no memory left.
#[test]
fn endless_recursion_fails_with_a_short_trace_in_the_rust_vm() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("deep.wren");
    fs::write(&path, "var f\nf = Fn.new { f.call() }\nf.call()").unwrap();
    let mut command = cargo_bin_cmd!("wren");
    let output = command.args(["--vm", "rust"]).arg(path).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(70), "{errors}");
    assert!(errors.starts_with("Runtime error: Stack overflow.\n"));
    assert!(errors.lines().count() < 300);
    assert!(errors.contains(" more calls\n"), "{errors}");
}
