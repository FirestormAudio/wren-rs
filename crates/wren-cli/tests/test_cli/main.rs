//! Integration tests for the Wren CLI binary.
//!
//! Uses `assert_cmd` to run the `wren` binary and check exit codes and output. All
//! tests run with both VMs.

use assert_cmd::cargo::cargo_bin_cmd;
use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

/// Helper: create a temp .wren file with the given source and return (dir, path).
fn wren_file(source: &str) -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.wren");
    fs::write(&path, source).unwrap();
    (dir, path)
}

mod same;

mod c_vm {
    const VM: &str = "c";
    include!("tests.rs");
}

mod rust_vm {
    const VM: &str = "rust";
    include!("tests.rs");
}
