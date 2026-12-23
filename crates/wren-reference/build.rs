//! Builds upstream Wren, unmodified and including its C compiler.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let wren = manifest.join("../../ext/wren/src");

    let mut build = cc::Build::new();
    for directory in ["vm", "optional"] {
        let mut files: Vec<_> = std::fs::read_dir(wren.join(directory))
            .expect("run `git submodule update --init`")
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "c"))
            .collect();
        files.sort();
        build.files(files).include(wren.join(directory));
    }
    build
        .include(wren.join("include"))
        .file(manifest.join("csrc/run.c"))
        .warnings(false)
        // Only link this to the executable. The tests also link wren-core, which
        // defines the same symbols.
        .cargo_metadata(false)
        .compile("wren_reference");
    let library = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        "wren_reference.lib"
    } else {
        "libwren_reference.a"
    };
    println!("cargo:rustc-link-arg-bins={}", out.join(library).display());
    if std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() == Ok("unix") {
        println!("cargo:rustc-link-arg-bins=-lm");
    }
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed={}", wren.display());
}
