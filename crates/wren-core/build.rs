//! Build script for wren-core.
//!
//! 1. Compiles the C Wren VM (from ext/wren/) and the FFI shim (csrc/shim.c)
//!    into a static library linked into this crate.
//!
//! 2. Generates individual `#[test]` functions from `.wren` test files in
//!    `test/language/`, `test/core/`, `test/regression/`, `test/limit/`,
//!    `test/meta/`, and `test/random/`.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ext_wren = manifest_dir.join("../../ext/wren");
    let vm_dir = ext_wren.join("src/vm");
    let include_dir = ext_wren.join("src/include");
    let optional_dir = ext_wren.join("src/optional");
    let shim_dir = manifest_dir.join("csrc");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    // Verify the submodule is initialized before attempting anything else.
    assert!(vm_dir.join("wren_vm.c").exists(), 
        "ext/wren submodule is not initialized ({})\n\n\
         Run:  git submodule update --init\n\
         or add `submodules: true` to your actions/checkout step.",
        vm_dir.join("wren_vm.c").display()
    );

    // ── 1. Patch C VM sources at build time ────────────────────────
    //
    // ext/wren/ is an unmodified submodule. We copy wren_vm.c into
    // OUT_DIR and apply minimal patches so the Rust compiler can be
    // used instead of the C compiler for imported modules, and so
    // shimRunClosure can call the static runInterpreter function.
    let patched_vm_dir = out_dir.join("patched_vm");
    fs::create_dir_all(&patched_vm_dir).unwrap();
    patch_wren_vm_c(&vm_dir, &patched_vm_dir);

    // ── 2. Compile the C Wren VM + shim ────────────────────────────
    let mut build = cc::Build::new();
    build
        // C Wren VM sources — use patched wren_vm.c from OUT_DIR
        .file(vm_dir.join("wren_core.c"))
        .file(vm_dir.join("wren_debug.c"))
        .file(vm_dir.join("wren_primitive.c"))
        .file(vm_dir.join("wren_utils.c"))
        .file(vm_dir.join("wren_value.c"))
        .file(patched_vm_dir.join("wren_vm.c"))
        // Optional modules
        .file(optional_dir.join("wren_opt_meta.c"))
        .file(optional_dir.join("wren_opt_random.c"))
        // Our shim
        .file(shim_dir.join("shim.c"))
        // Include paths
        .include(&include_dir)
        .include(&vm_dir)
        .include(&optional_dir)
        .include(&shim_dir)
        // Defines — enable optional modules
        .define("WREN_OPT_META", "1")
        .define("WREN_OPT_RANDOM", "1")
        // Optimization
        .opt_level(3)
        // Warnings
        .warnings(false);

    // ── wasm (wasm32-wasip1) branch ────────────────────────────────
    //
    // The Deluge web debugger builds this crate to `wasm32-wasip1` so the C VM
    // runs in a browser Web Worker. Unlike the host build, `cc`'s default clang
    // invocation can't find libc headers (`<string.h>`, `<math.h>`, …) for the
    // wasm target, so we point it at a wasi-sdk sysroot via `WASI_SYSROOT`.
    //
    // Mirrors `deluge-sdk`'s `wren-sys/build.rs` wasm branch, with one crucial
    // difference: that crate targets `wasm32-unknown-unknown` (no std libc) and
    // must LINK wasi-libc + libm from the sysroot itself. We target
    // `wasm32-wasip1`, whose Rust `std` ALREADY bundles and links wasi-libc +
    // libm. Linking a SECOND copy from the sysroot produces duplicate-symbol
    // errors, so here we only pass `--sysroot` for COMPILATION (headers) and do
    // NOT emit `rustc-link-lib=static=c`/`=m` — the C runtime symbols
    // (memcpy/malloc/realloc/free/snprintf/the math intrinsics) resolve against
    // the libc that Rust std links. See docs / task-3.1 report.
    let wasm = env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    if wasm {
        let sysroot = env::var("WASI_SYSROOT").expect(
            "wasm build of wren-core needs WASI_SYSROOT pointing at a wasi-sdk \
             sysroot so the C VM can resolve libc headers (<string.h>, <math.h>, …)",
        );
        // `cc` already adds `--target=wasm32-wasip1` from the Cargo TARGET; we
        // only need the sysroot so clang finds wasi-libc's headers.
        build
            .flag(format!("--sysroot={sysroot}"))
            .flag("-ffunction-sections")
            .flag("-fdata-sections");

        // ── wasm32-wasip1-threads sub-branch ───────────────────────────
        //
        // The threads target (used by the debugger, which runs the VM on a
        // spawned `std::thread`) builds `std` with a *shared* linear memory and
        // the `atomics`+`bulk-memory` wasm features. `wasm-ld` refuses to emit
        // `--shared-memory` if ANY input object was compiled WITHOUT `atomics`,
        // so the C VM objects must be compiled with matching features or the
        // final link fails with a feature-mismatch error.
        //
        // The Rust `wasm32-wasip1-threads` target spec already supplies the
        // shared-memory *linker* args (`--import-memory --export-memory
        // --shared-memory --max-memory=…`) and enables `+atomics,+bulk-memory,
        // +mutable-globals` for the Rust codegen units, so we do NOT add any
        // linker flags here — only the matching *compile* features for clang.
        //
        // GATED on the target name so the single-threaded `wasm32-wasip1` build
        // (Task 3.1) and host builds are completely unaffected.
        let threads = env::var("TARGET")
            .is_ok_and(|t| t.contains("threads"))
            || env::var("CARGO_CFG_TARGET_FEATURE")
                .is_ok_and(|f| f.split(',').any(|feat| feat == "atomics"));
        if threads {
            build
                .flag("-matomics")
                .flag("-mbulk-memory")
                .flag("-mmutable-globals");
        }

        // NOTE: intentionally NO `rustc-link-lib=static=c`/`=m` here (see above).
        //
        // ONE exception: `clock()` (C89 process CPU time, used by `System.clock`
        // and the VM's GC timing) is not in the main wasi-libc — under WASI it's
        // emulated in `libwasi-emulated-process-clocks.a`, which Rust std does
        // NOT bundle. Link just that tiny archive (it defines only
        // `clock`/`getrusage`/`times`, all weak — no duplicate-symbol risk).
        //
        // Pick the archive variant that matches the wasm features: the threads
        // build needs the `wasm32-wasi-threads/` copy (compiled WITH `atomics`),
        // or `wasm-ld` rejects it when emitting a `--shared-memory` module.
        let clock_lib_dir = if threads {
            "wasm32-wasi-threads"
        } else {
            "wasm32-wasi"
        };
        println!("cargo:rustc-link-search=native={sysroot}/lib/{clock_lib_dir}");
        println!("cargo:rustc-link-lib=static=wasi-emulated-process-clocks");
        println!("cargo:rerun-if-env-changed=WASI_SYSROOT");
    }

    // Output
    build.compile("wren_c");

    println!("cargo:rerun-if-changed=csrc/shim.c");
    println!("cargo:rerun-if-changed=csrc/shim.h");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_DEBUG");
    println!(
        "cargo:rerun-if-changed={}",
        vm_dir.join("wren_vm.c").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        vm_dir.join("wren_vm.h").display()
    );

    // ── 3. Generate wren_test_suite.rs ─────────────────────────────
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("Could not find workspace root")
        .to_path_buf();

    // Use the upstream reference tests from the ext/wren submodule as the base
    // test suite. Workspace-local files under test/ with the same category-relative
    // path override their ext/wren counterparts (useful for skip annotations, bug
    // fixes, or additional test-specific expectations). Entirely new test files in
    // test/ are added on top of the upstream suite.
    let ext_test_root = workspace_root.join("ext").join("wren").join("test");
    let local_test_root = workspace_root.join("test");
    let categories = ["language", "core", "regression", "limit", "meta", "random"];

    // Build the set of category-relative paths present in the local test tree
    // (e.g. "language/class/newline_after_static.wren").  These take priority
    // over the corresponding ext/wren files.
    let mut local_overrides: HashSet<PathBuf> = HashSet::new();
    for category in &categories {
        let dir = local_test_root.join(category);
        if dir.exists() {
            collect_relative_wren_paths(&dir, &local_test_root, &mut local_overrides);
        }
    }

    let mut test_file = fs::File::create(Path::new(&out_dir).join("wren_test_suite.rs")).unwrap();

    writeln!(
        test_file,
        "// Auto-generated by build.rs — do not edit manually\n"
    )
    .unwrap();

    let mut count = 0;

    // Generate tests from ext/wren, skipping any files overridden locally.
    for category in &categories {
        let dir = ext_test_root.join(category);
        if dir.exists() {
            collect_tests_with_skip(
                &dir,
                &ext_test_root,
                &local_overrides,
                &workspace_root,
                &mut test_file,
                &mut count,
            );
        }
    }

    // Generate tests from local test dirs (overrides + workspace-only tests).
    for category in &categories {
        let dir = local_test_root.join(category);
        if dir.exists() {
            collect_tests(&dir, &workspace_root, &mut test_file, &mut count);
        }
    }

    // Rerun if any test files change.
    for category in &categories {
        let ext_dir = ext_test_root.join(category);
        let local_dir = local_test_root.join(category);
        for dir in [&ext_dir, &local_dir] {
            if dir.exists() {
                println!("cargo:rerun-if-changed={}", dir.display());
            }
        }
    }

    eprintln!("Generated {count} wren test functions for wren-core");
}

/// Recursively collect all `.wren` file paths relative to `root` into `out`.
fn collect_relative_wren_paths(dir: &Path, root: &Path, out: &mut HashSet<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(Result::ok).collect();
    entries.sort_by_key(fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_relative_wren_paths(&path, root, out);
        } else if path.extension().is_some_and(|e| e == "wren") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.insert(rel.to_path_buf());
            }
        }
    }
}

/// Like `collect_tests` but skips any file whose path relative to
/// `ext_test_root` is present in `local_overrides`.
fn collect_tests_with_skip(
    dir: &Path,
    ext_test_root: &Path,
    local_overrides: &HashSet<PathBuf>,
    workspace_root: &Path,
    out: &mut fs::File,
    count: &mut usize,
) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(Result::ok).collect();
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_tests_with_skip(
                &path,
                ext_test_root,
                local_overrides,
                workspace_root,
                out,
                count,
            );
        } else if path.extension().is_some_and(|e| e == "wren") {
            // Skip if there is a local workspace override for this file.
            if let Ok(rel) = path.strip_prefix(ext_test_root) {
                if local_overrides.contains(rel) {
                    continue;
                }
            }
            emit_test_fn(&path, workspace_root, out, count);
        }
    }
}

fn collect_tests(dir: &Path, workspace_root: &Path, out: &mut fs::File, count: &mut usize) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(Result::ok).collect();
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_tests(&path, workspace_root, out, count);
        } else if path.extension().is_some_and(|e| e == "wren") {
            emit_test_fn(&path, workspace_root, out, count);
        }
    }
}

/// Emit a single `#[test]` function for the given `.wren` file.
fn emit_test_fn(path: &Path, workspace_root: &Path, out: &mut fs::File, count: &mut usize) {
    let Ok(source) = fs::read_to_string(path) else {
        return;
    };

    // Skip nontest files
    if source.lines().any(|l| l.trim() == "// nontest") {
        return;
    }

    // Check for skip annotation
    let skip_reason = source
        .lines()
        .find(|l| l.trim().starts_with("// skip:"))
        .map(|l| l.trim().trim_start_matches("// skip:").trim().to_string());

    // Build test function name from relative path
    let rel_path = path.strip_prefix(workspace_root).unwrap_or(path);
    let raw_name = rel_path
        .to_string_lossy()
        .replace(['\\', '/', '.', '-', ' '], "_")
        .replace("__", "_");
    let test_name = to_snake_case(raw_name.trim_start_matches('_'));

    let abs_path_str = path.to_string_lossy().replace('\\', "/");

    if let Some(reason) = skip_reason {
        writeln!(
            out,
            "#[test]\n#[ignore = {reason:?}]\nfn {test_name}() {{\n    // Skipped: {reason}\n}}\n"
        )
        .unwrap();
    } else {
        writeln!(
            out,
            "#[test]\nfn {test_name}() {{\n    run_wren_test({abs_path_str:?});\n}}\n"
        )
        .unwrap();
    }

    *count += 1;
}

/// Convert a `mixedCase_name` to `mixed_case_name` by inserting underscores
/// before uppercase letters that follow a lowercase letter or digit.
fn to_snake_case(s: &str) -> String {
    let mut result = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if c.is_ascii_uppercase() && !result.is_empty() && !result.ends_with('_') {
            result.push('_');
        }
        result.push(c.to_ascii_lowercase());
    }
    result
}

// ── Build-time C source patching ───────────────────────────────────────
//
// We apply minimal patches to the upstream wren_vm.c so the Rust compiler
// can be used for imported modules, and so shimRunClosure can call the
// file-static `runInterpreter`.  The submodule stays clean.
//
// We use a **global** function pointer instead of a struct field to avoid
// having to patch wren_vm.h (which is transitively included by many
// headers, making header patching fragile with include guards).

/// Patch `wren_vm.c`:
///
/// 1. Add a global `wrenCompileModuleFn` function pointer at the top.
///
/// 2. Replace the single `wrenCompile` call in `compileInModule` with a
///    conditional branch through the global pointer.
///
/// 3. Append `shimRunClosure` which needs access to the file-static
///    `runInterpreter`.
fn patch_wren_vm_c(vm_dir: &Path, out_dir: &Path) {
    let wren_vm_c = vm_dir.join("wren_vm.c");
    let src = fs::read_to_string(&wren_vm_c).unwrap_or_else(|e| {
        panic!(
            "failed to read {}: {e}\n\n\
             The ext/wren submodule is missing. Run:\n  \
             git submodule update --init",
            wren_vm_c.display()
        )
    });
    // Normalise line endings so that string patterns containing `\n` match on
    // Windows where git may check out files with CRLF endings.
    let src = src.replace("\r\n", "\n");

    // Patch 1: Add a global compile callback pointer after the includes.
    // We insert it right before defaultReallocate, after the include block.
    let patched = src.replacen(
        "// The behavior of realloc()",
        "// [patched by build.rs] Global callback that replaces the C compiler\n\
         // when compiling imported modules at runtime.\n\
         static ObjFn* (*wrenCompileModuleFn)(WrenVM* vm, ObjModule* module,\n\
         \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20const char* source) = NULL;\n\
         \n\
         // [patched by build.rs] Setter so Rust can install the callback.\n\
         void shimSetCompileModuleFn(\n\
         \x20\x20\x20\x20ObjFn* (*fn)(WrenVM*, ObjModule*, const char*))\n\
         {\n\
         \x20\x20\x20\x20wrenCompileModuleFn = fn;\n\
         }\n\
         \n\
         // The behavior of realloc()",
        1,
    );
    assert_ne!(
        src, patched,
        "wren_vm.c global-pointer patch target not found"
    );

    // Patch 2: compileInModule — replace wrenCompile() with the callback.
    // No fallback branch: the callback is always installed by the Rust side.
    let before_patch2 = patched.as_str();
    let patched = patched.replace(
        "  ObjFn* fn = wrenCompile(vm, module, source, isExpression, printErrors);\n",
        "  // [patched by build.rs] Use Rust compiler callback instead of C compiler.\n\
         \x20\x20ObjFn* fn = wrenCompileModuleFn(vm, module, source);\n",
    );
    assert_ne!(
        before_patch2,
        patched.as_str(),
        "wren_vm.c compile-callback patch target not found"
    );

    // Patch 3: append shimRunClosure (needs static runInterpreter)
    let patched = format!(
        "{patched}\n\
         // [patched by build.rs] Run a pre-compiled ObjFn on a new fiber.\n\
         // This must live in wren_vm.c because runInterpreter is file-static.\n\
         WrenInterpretResult shimRunClosure(WrenVM* vm, ObjFn* fn)\n\
         {{\n\
         \x20\x20\x20\x20wrenPushRoot(vm, (Obj*)fn);\n\
         \x20\x20\x20\x20ObjClosure* closure = wrenNewClosure(vm, fn);\n\
         \x20\x20\x20\x20wrenPushRoot(vm, (Obj*)closure);\n\
         \n\
         \x20\x20\x20\x20ObjFiber* fiber = wrenNewFiber(vm, closure);\n\
         \x20\x20\x20\x20wrenPushRoot(vm, (Obj*)fiber);\n\
         \n\
         \x20\x20\x20\x20vm->fiber = fiber;\n\
         \x20\x20\x20\x20vm->apiStack = NULL;\n\
         \n\
         \x20\x20\x20\x20wrenPopRoot(vm); // fiber\n\
         \x20\x20\x20\x20wrenPopRoot(vm); // closure\n\
         \x20\x20\x20\x20wrenPopRoot(vm); // fn\n\
         \n\
         \x20\x20\x20\x20return runInterpreter(vm, fiber);\n\
         }}\n"
    );

    // Debug-hook patches — only when the `debug` feature is enabled.
    let patched = if env::var_os("CARGO_FEATURE_DEBUG").is_some() {
        patch_wren_vm_debug(&patched)
    } else {
        patched
    };

    fs::write(out_dir.join("wren_vm.c"), patched).unwrap();
}

/// Applies the debug-hook patches to wren_vm.c. Only called when the `debug`
/// feature is enabled. Adds a global hook pointer + setter, a `DEBUG_HOOK()`
/// macro, and call sites at both dispatch variants.
fn patch_wren_vm_debug(src: &str) -> String {
    // D1: globals + setter, inserted before runInterpreter.
    let anchor = "static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)";
    let globals = "// [patched by build.rs] Debug hook (enabled by `debug` feature).\n\
        typedef void (*WrenDebugHookFn)(WrenVM* vm, ObjFiber* fiber, uint8_t* ip);\n\
        static WrenDebugHookFn wrenDebugHook = NULL;\n\
        void shimSetDebugHook(WrenDebugHookFn fn) { wrenDebugHook = fn; }\n\n";
    let d1 = src.replacen(anchor, &format!("{globals}{anchor}"), 1);
    assert_ne!(
        src,
        d1.as_str(),
        "wren_vm.c debug globals patch target not found"
    );

    // D2: define DEBUG_HOOK after the no-trace branch of the trace macro.
    let trace_anchor = "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)\n  #endif";
    let macro_def = format!(
        "{trace_anchor}\n\n  \
         // [patched by build.rs] Debug hook fires each instruction when installed.\n  \
         #define DEBUG_HOOK() do {{ if (wrenDebugHook != NULL) {{ STORE_FRAME(); \
         wrenDebugHook(vm, fiber, ip); }} }} while (false)"
    );
    let d2 = d1.replacen(trace_anchor, &macro_def, 1);
    assert_ne!(
        d1.as_str(),
        d2.as_str(),
        "wren_vm.c DEBUG_HOOK macro anchor not found"
    );

    // D3: call DEBUG_HOOK at both dispatch sites (computed-goto + switch).
    let d3 = d2.replace(
        "DEBUG_TRACE_INSTRUCTIONS();",
        "DEBUG_TRACE_INSTRUCTIONS(); DEBUG_HOOK();",
    );
    assert_ne!(
        d2.as_str(),
        d3.as_str(),
        "wren_vm.c dispatch call-site anchor not found"
    );

    // D4: error-hook globals + setter, inserted alongside the D1 globals (before
    // runInterpreter). A second insertion keeps the diff localized.
    let err_globals = "// [patched by build.rs] Error hook (enabled by `debug` feature).\n\
        typedef void (*WrenDebugErrorHookFn)(WrenVM* vm, ObjFiber* fiber);\n\
        static WrenDebugErrorHookFn wrenDebugErrorHook = NULL;\n\
        void shimSetDebugErrorHook(WrenDebugErrorHookFn fn) { wrenDebugErrorHook = fn; }\n\n";
    let anchor = "static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)";
    let d4 = d3.replacen(anchor, &format!("{err_globals}{anchor}"), 1);
    assert_ne!(
        d3.as_str(),
        d4.as_str(),
        "wren_vm.c error-hook globals anchor not found"
    );

    // D5: define DEBUG_ERROR_HOOK next to DEBUG_HOOK (after the no-trace branch).
    let trace_anchor = "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)\n  #endif";
    let err_macro = format!(
        "{trace_anchor}\n\n  \
         // [patched by build.rs] Error hook fires at a runtime error, before unwind.\n  \
         #define DEBUG_ERROR_HOOK() do {{ if (wrenDebugErrorHook != NULL) {{ \
         wrenDebugErrorHook(vm, fiber); }} }} while (false)"
    );
    let d5 = d4.replacen(trace_anchor, &err_macro, 1);
    assert_ne!(
        d4.as_str(),
        d5.as_str(),
        "wren_vm.c DEBUG_ERROR_HOOK macro anchor not found"
    );

    // D6: splice the hook call into RUNTIME_ERROR, after STORE_FRAME, before the
    // unwind. `runtimeError(vm);` appears only in the RUNTIME_ERROR macro body.
    let d6 = d5.replacen(
        "runtimeError(vm);",
        "DEBUG_ERROR_HOOK(); runtimeError(vm);",
        1,
    );
    assert_ne!(
        d5.as_str(),
        d6.as_str(),
        "wren_vm.c RUNTIME_ERROR splice target not found"
    );

    d6
}
