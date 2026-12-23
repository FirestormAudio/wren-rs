//! Compiles upstream's C VM like `wren-sys` in deluge-wren does, and links it
//! like `wren-firmware`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const CPU: [&str; 3] = ["-mcpu=cortex-a9", "-mfloat-abi=hard", "-mfpu=neon-vfpv3"];

fn main() {
    let wren = PathBuf::from("../../../../ext/wren/src");
    let (vm, optional) = (wren.join("vm"), wren.join("optional"));
    assert!(
        vm.join("wren_vm.c").exists(),
        "the ext/wren submodule is missing. Run: git submodule update --init"
    );
    let device = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none");
    let arm = env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("arm");

    let mut build = cc::Build::new();
    build
        .files(
            ["compiler", "core", "debug", "primitive", "utils", "value"]
                .map(|name| vm.join(format!("wren_{name}.c"))),
        )
        // Includes wren_vm.c.
        .file("csrc/vm.c")
        .file(optional.join("wren_opt_meta.c"))
        .file(optional.join("wren_opt_random.c"))
        .includes([&wren.join("include"), &vm, &optional])
        .define("WREN_OPT_META", "1")
        .define("WREN_OPT_RANDOM", "1")
        .flag("-fno-strict-aliasing")
        .opt_level(2)
        .debug(false)
        .warnings(false);
    if arm {
        build.flags(CPU);
    }
    if device {
        build
            .file("csrc/support.c")
            .flags([
                "-ffunction-sections",
                "-fdata-sections",
                "-fno-unwind-tables",
                "-fno-asynchronous-unwind-tables",
                "-fno-common",
            ])
            .compiler("arm-none-eabi-gcc")
            .archiver("arm-none-eabi-ar");
    }
    build.compile("wren_c");

    if device {
        link_firmware();
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed={}", wren.display());
}

fn link_firmware() {
    // The stack has to be defined before the linker script. With RTT there is
    // less room for it.
    let stack = if env::var_os("CARGO_FEATURE_RTT").is_some() {
        "0x30000"
    } else {
        "0x40000"
    };
    println!("cargo:rustc-link-arg-bins=--defsym=PROGRAM_STACK_SIZE={stack}");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");

    // Without this, newlib prints nothing for `%g`.
    println!("cargo:rustc-link-arg-bins=-u");
    println!("cargo:rustc-link-arg-bins=_printf_float");
    println!("cargo:rustc-link-arg-bins=--start-group");
    for library in ["libc_nano.a", "libm.a", "libnosys.a"] {
        println!("cargo:rustc-link-arg-bins={}", newlib(library));
    }
    println!("cargo:rustc-link-arg-bins=--end-group");
}

fn newlib(library: &str) -> String {
    let output = Command::new("arm-none-eabi-gcc")
        .args(CPU)
        .arg(format!("-print-file-name={library}"))
        .output()
        .expect("arm-none-eabi-gcc is not installed");
    let path = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    assert!(Path::new(&path).is_file(), "{library} is not installed");
    path
}
