# wren-macros

Procedural macros for ergonomic embedding of [Wren](http://wren.io/) foreign classes and methods in Rust.

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Macros

### `#[derive(WrenForeign)]`

Derive the boilerplate needed to expose a Rust struct as a Wren foreign class.

### `#[wren_methods]`

Annotate an `impl` block to automatically generate Wren method dispatch for each function.

### `#[wren]`

Combined attribute for declaring a complete foreign class implementation.

## Example

```rust
use wren_macros::{WrenForeign, wren_methods};

#[derive(WrenForeign)]
struct Counter {
    value: i32,
}

#[wren_methods]
impl Counter {
    fn new() -> Self { Counter { value: 0 } }
    fn increment(&mut self) { self.value += 1; }
    fn value(&self) -> f64 { self.value as f64 }
}
```

See [`crates/wren/examples/`](../wren/examples/) for complete working examples.

## License

MIT — see [LICENSE](../../LICENSE) for details.
