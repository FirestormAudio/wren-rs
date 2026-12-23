//! The optional "meta" module, which compiles code at run time.

use std::sync::{Arc, Mutex};

use wren_core::vm::CWrenVm;

fn run(script: &str) -> (Result<(), String>, String) {
    let output = Arc::new(Mutex::new(String::new()));
    let out = output.clone();
    let mut vm = CWrenVm::new(move |text| out.lock().unwrap().push_str(text));
    let script = format!("import \"meta\" for Meta\n{script}");
    let result = vm.interpret("main", &script).map_err(|e| e.to_string());
    let text = output.lock().unwrap().clone();
    (result, text)
}

#[test]
fn compiled_expression_returns_its_value() {
    let (result, output) = run("
var x = 5
System.print(Meta.compileExpression(\"1 + 2\").call())
System.print(Meta.compileExpression(\"x * 2\").call())
System.print(Meta.compileExpression(\"Fn.new {|a| a + x }\").call().call(1))
System.print(Meta.compile(\"x = 7\").call())
System.print(x)");
    assert_eq!((result, output.as_str()), (Ok(()), "3\n10\n6\nnull\n7\n"));
}

#[test]
fn invalid_expression_compiles_to_null() {
    let sources = [
        "1 +",
        "var y = 1",
        "1 2",
        "class A {}",
        "nope",
        "",
        "1 // comment\\n2",
    ];
    for source in sources {
        let (result, output) = run(&format!(
            "System.print(Meta.compileExpression(\"{source}\"))"
        ));
        assert_eq!((result, output.as_str()), (Ok(()), "null\n"), "{source}");
    }
}
