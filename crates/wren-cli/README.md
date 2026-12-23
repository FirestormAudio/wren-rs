# wren-cli

Command-line interpreter for running [Wren](http://wren.io/) scripts.

Part of the [`wren-rs`](https://github.com/FirestormAudio/wren-rs) workspace.

## Usage

```sh
# Run a .wren script
wren path/to/script.wren

# Or via cargo
cargo run --bin wren --release -- path/to/script.wren
```

Without a script, `wren` starts an interactive session.

Imports that start with `./` or `../` are relative to the importing file. Other
imports are relative to the directory of the script: `import "lib/a"` loads
`lib/a.wren` next to it. `random` and `meta` are built in.

## Building

```sh
cargo build -p wren-cli --release
# Binary is at target/release/wren
```

## License

MIT — see [LICENSE](../../LICENSE) for details.
