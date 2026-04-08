use wren::WrenVm;

fn main() {
    println!("=== Wren Hello World Example ===\n");

    let mut vm = WrenVm::new(|text| print!("{text}"));

    let result = vm.interpret(
        "main",
        r#"
        System.print("Hello from Wren!")
        System.print("The Wren VM is working!")
    "#,
    );

    match result {
        Ok(()) => println!("\n✓ Script executed successfully!"),
        Err(e) => eprintln!("\n✗ Error: {e}"),
    }
}
