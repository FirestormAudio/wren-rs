// Example: Conway's Game of Life
//
// Demonstrates loading a .wren file and running pure Wren computation.
// No foreign classes needed — all logic lives in game_of_life.wren.

use wren::WrenVm;

fn main() {
    println!("=== Conway's Game of Life ===\n");

    let source = include_str!("../../../examples/game_of_life.wren");

    let mut vm = WrenVm::new(|text| print!("{text}"));

    match vm.interpret("game_of_life", source) {
        Ok(()) => {}
        Err(e) => eprintln!("Error: {e:?}"),
    }
}
