# wren-macros

Procedural macros for ergonomic embedding of [Wren](http://wren.io/) foreign classes and methods in Rust.

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Macros

### `#[derive(WrenForeign)]`

Makes a struct usable as a foreign class. Set its name and module in Wren with
`#[wren_class(name = "Name", module = "module")]`, and mark fields that Wren can
read with `#[wren(getter)]`.

### `#[wren_methods]` and `#[wren]`

Put `#[wren_methods]` on an `impl` block to generate `register()` and
`to_wren()`. The methods visible to Wren are those marked `#[wren]`,
`#[wren(static)]`, `#[wren(getter)]` or `#[wren(constructor)]`. Without a
constructor, objects are created with `Default`.

## Example

```rust
use wren::prelude::*;

#[derive(WrenForeign)]
struct Counter {
    value: f64,
}

#[wren_methods]
impl Counter {
    #[wren(constructor)]
    fn new(start: f64) -> Self { Counter { value: start } }

    #[wren]
    fn increment(&mut self, amount: f64) { self.value += amount; }

    #[wren(getter)]
    fn value(&self) -> f64 { self.value }
}
```

See [`crates/wren/examples/`](../wren/examples/) for complete working examples.

## License

MIT — see [LICENSE](../../LICENSE) for details.
