# wren-macros

Procedural macros for ergonomic embedding of [Wren](http://wren.io/) foreign classes and methods in Rust.

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Macros

### `#[derive(WrenForeign)]`

Makes a struct usable as a foreign class. Set its name and module in Wren with
`#[wren_class(name = "Name", module = "module")]`, and mark fields that Wren can
read with `#[wren(getter)]`. With `#[wren_class(no_constructor)]`, only Rust
creates objects.

### `#[wren_methods]` and `#[wren]`

Put `#[wren_methods]` on an `impl` block to generate `register()` and
`to_wren()`. The methods visible to Wren are those marked `#[wren]`,
`#[wren(static)]`, `#[wren(getter)]` or `#[wren(constructor)]`. Without a
constructor, objects are created with `Default`.

| Parameters | Results |
|---|---|
| numbers, `bool`, `String`, `&str`, `&[u8]` | the same |
| `Option`, `Vec`, tuples | the same, and `Result`, whose `Err` aborts the fiber |
| `&T` and `&mut T` for foreign classes, or `T` for a copy | `T` |
| `List`, `Map`, `Handle`, `Function` | `Handle`, `Function` |
| types that implement `FromWren` | types that implement `IntoWren` |

An argument of another type, or a number that the parameter can't hold, is an
error in Wren: `Argument 1 must be a whole number from 0 to 255.` So is an object
that is needed mutably twice: `Counter is already in use.`

The generated code contains no `unsafe`.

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
