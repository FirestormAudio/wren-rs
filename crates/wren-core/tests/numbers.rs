//! Operators on number literals. The compiler used to fold these itself, with
//! different rules than the VM.

use std::sync::{Arc, Mutex};

use wren_core::vm::CWrenVm;

fn eval(expression: &str) -> String {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut vm = CWrenVm::new(move |text| out.lock().unwrap().push_str(text));
    vm.interpret("main", &format!("System.print({expression})"))
        .unwrap();
    let text = output.lock().unwrap().trim_end().to_string();
    text
}

#[test]
fn literals_behave_like_variables() {
    let expected = [
        ("1 << 31", "2147483648"),
        ("1 << 4", "16"),
        ("~0", "4294967295"),
        ("3 * 2", "6"),
        ("(1 + 2) * 2", "6"),
        ("7 % 4 - 0.5", "2.5"),
        ("1 / 0", "infinity"),
    ];
    for (expression, value) in expected {
        assert_eq!(eval(expression), value, "{expression}");
    }
}

/// C doesn't define what the bits of a negative number are, so they depend on the
/// processor: on ARM they are all 0.
#[test]
fn negative_literals_behave_like_variables() {
    let expected = [
        ("-1 & 255", "Fn.new {|a, b| a & b }.call(-1, 255)", "255"),
        ("~(-1)", "Fn.new {|a| ~a }.call(-1)", "0"),
        ("-1 | 0", "Fn.new {|a, b| a | b }.call(-1, 0)", "4294967295"),
        ("-1 ^ 1", "Fn.new {|a, b| a ^ b }.call(-1, 1)", "4294967294"),
        (
            "-8 >> 1",
            "Fn.new {|a, b| a >> b }.call(-8, 1)",
            "2147483644",
        ),
    ];
    for (literals, variables, on_x86_64) in expected {
        let value = eval(literals);
        assert_eq!(value, eval(variables), "{literals}");
        if cfg!(target_arch = "x86_64") {
            assert_eq!(value, on_x86_64, "{literals}");
        }
    }
}

#[test]
fn doubling_a_local_reads_the_right_slot() {
    assert_eq!(
        eval("Fn.new {|a, b| [a, (b + 1) * 2, a * 2] }.call(3, 4)"),
        "[3, 10, 6]"
    );
}
