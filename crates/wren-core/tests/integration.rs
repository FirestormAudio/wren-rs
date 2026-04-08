//! Integration tests for the C-Wren bytecode backend.
//!
//! These tests compile Wren source using the Rust frontend, serialize the
//! bytecode for the C VM, and execute it — exercising the full pipeline.

use std::sync::{Arc, Mutex};
use wren_core::vm::CWrenVm;

fn capture_vm() -> (CWrenVm, Arc<Mutex<String>>) {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let vm = CWrenVm::new(move |text| {
        out.lock().unwrap().push_str(text);
    });
    (vm, output)
}

#[test]
fn hello_world() {
    let (mut vm, output) = capture_vm();
    vm.interpret("main", r#"System.print("Hello, world!")"#)
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "Hello, world!\n");
}

#[test]
fn arithmetic() {
    let (mut vm, output) = capture_vm();
    vm.interpret("main", "System.print(1 + 2 * 3)")
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "7\n");
}

#[test]
fn string_concatenation() {
    let (mut vm, output) = capture_vm();
    vm.interpret("main", r#"System.print("hello" + " " + "world")"#)
        .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "hello world\n");
}

#[test]
fn variables() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r"
        var x = 10
        var y = 20
        System.print(x + y)
        ",
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "30\n");
}

#[test]
fn if_else() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r#"
        var x = 5
        if (x > 3) {
            System.print("big")
        } else {
            System.print("small")
        }
        "#,
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "big\n");
}

#[test]
fn while_loop() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r#"
        var i = 0
        while (i < 5) {
            System.write(i)
            i = i + 1
        }
        System.print("")
        "#,
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "01234\n");
}

#[test]
fn for_loop() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r#"
        for (i in 1..5) {
            System.write(i)
        }
        System.print("")
        "#,
    )
    .expect("interpret should succeed");
    // In Wren, `..` is an inclusive range, so 1..5 yields 1, 2, 3, 4, 5.
    assert_eq!(output.lock().unwrap().as_str(), "12345\n");
}

#[test]
fn class_definition() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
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
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "Hello, Wren!\n");
}

#[test]
fn simple_class() {
    let (mut vm, _output) = capture_vm();
    vm.interpret(
        "main",
        r"
        class Foo {
            construct new() {}
        }
        var f = Foo.new()
        System.print(f)
        ",
    )
    .expect("interpret should succeed");
}

#[test]
fn closures() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r"
        var makeCounter = Fn.new {
            var count = 0
            return Fn.new {
                count = count + 1
                return count
            }
        }
        var counter = makeCounter.call()
        System.print(counter.call())
        System.print(counter.call())
        System.print(counter.call())
        ",
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "1\n2\n3\n");
}

#[test]
fn list_operations() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r"
        var list = [1, 2, 3]
        list.add(4)
        System.print(list.count)
        System.print(list[3])
        ",
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "4\n4\n");
}

#[test]
fn map_operations() {
    let (mut vm, output) = capture_vm();
    vm.interpret(
        "main",
        r#"
        var map = {"a": 1, "b": 2}
        System.print(map["a"])
        map["c"] = 3
        System.print(map.count)
        "#,
    )
    .expect("interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "1\n3\n");
}

#[test]
fn multiple_interpret_calls() {
    let (mut vm, output) = capture_vm();
    vm.interpret("main", r#"System.write("one")"#)
        .expect("first interpret should succeed");
    vm.interpret("main", r#"System.write("two")"#)
        .expect("second interpret should succeed");
    assert_eq!(output.lock().unwrap().as_str(), "onetwo");
}
