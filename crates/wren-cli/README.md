# wren-cli

Command-line interpreter for running [Wren](http://wren.io/) scripts.

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Usage

```sh
# Run a .wren script
wren-cli path/to/script.wren

# Or via cargo
cargo run --bin wren --release -- path/to/script.wren
```

## Building

```sh
cargo build -p wren-cli --release
# Binary is at target/release/wren
```

## License

MIT — see [LICENSE](../../LICENSE) for details.
