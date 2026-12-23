//! Compiles the C sources of Wren and `csrc/shim.c`.
//!
//! A few changes to these are made in copies, so that the submodule with the
//! sources stays unmodified.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    // `wren` is a link to the submodule, or a directory in the published crate.
    // Git for Windows does not create links by default.
    let wren = [manifest.join("wren"), manifest.join("../../ext/wren/src")]
        .into_iter()
        .find(|path| path.join("vm/wren_vm.c").exists())
        .expect("the ext/wren submodule is missing. Run: git submodule update --init");
    let (vm, optional) = (wren.join("vm"), wren.join("optional"));

    let mut vm_patches = FOREIGN_CALLS.to_vec();
    vm_patches.push(FINALIZERS);
    if env::var_os("CARGO_FEATURE_DEBUG").is_some() {
        vm_patches.extend(DEBUG_HOOKS);
    }
    let patched = [
        patched_copy(&vm.join("wren_vm.c"), &out, &vm_patches, RUN_CLOSURE),
        patched_copy(&vm.join("wren_core.c"), &out, &CORE_CHECKS, ""),
        patched_copy(&vm.join("wren_debug.c"), &out, &[FIBER_LINES], ""),
        patched_copy(&vm.join("wren_value.c"), &out, &FIND_BYTES, ""),
    ];

    let mut build = cc::Build::new();
    build
        .files(["primitive", "utils"].map(|name| vm.join(format!("wren_{name}.c"))))
        .files(patched)
        .file(optional.join("wren_opt_meta.c"))
        .file(optional.join("wren_opt_random.c"))
        .file(manifest.join("csrc/shim.c"))
        .includes([
            &wren.join("include"),
            &vm,
            &optional,
            &manifest.join("csrc"),
        ])
        .define("WREN_OPT_META", "1")
        .define("WREN_OPT_RANDOM", "1")
        .opt_level(3)
        .warnings(false);
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        configure_wasi(&mut build);
    }
    build.compile("wren_c");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=csrc");
    println!("cargo:rerun-if-changed={}", wren.display());
}

/// Settings for the `wasm32-wasip1` targets.
///
/// The C headers come from the wasi-sdk sysroot in `WASI_SYSROOT`. Its libc is
/// not linked, because Rust's `std` already contains one, and two copies would
/// define the same symbols.
fn configure_wasi(build: &mut cc::Build) {
    println!("cargo:rerun-if-env-changed=WASI_SYSROOT");
    let sysroot = env::var("WASI_SYSROOT")
        .expect("WASI_SYSROOT must be the path of a wasi-sdk sysroot, for the C headers");
    build
        .flag(format!("--sysroot={sysroot}"))
        .flag("-ffunction-sections")
        .flag("-fdata-sections");

    // With threads, memory is shared, and then the linker only accepts objects
    // that were compiled with these features.
    let threads = env::var("TARGET").is_ok_and(|target| target.contains("threads"))
        || env::var("CARGO_CFG_TARGET_FEATURE")
            .is_ok_and(|features| features.split(',').any(|feature| feature == "atomics"));
    if threads {
        build
            .flag("-matomics")
            .flag("-mbulk-memory")
            .flag("-mmutable-globals");
    }

    // `clock()` is not in the libc of `std`, but in this small library.
    let directory = if threads {
        "wasm32-wasi-threads"
    } else {
        "wasm32-wasi"
    };
    println!(
        "cargo:rustc-link-search=native={}",
        Path::new(&sysroot).join("lib").join(directory).display()
    );
    println!("cargo:rustc-link-lib=static=wasi-emulated-process-clocks");
}

/// A change to a file: a piece of code, how often it occurs, and what to
/// replace it with.
type Patch = (&'static str, usize, &'static str);

/// Foreign methods are bound to pointers that only Rust knows how to call.
///
/// They can also use more slots than they were called with. That can move the
/// stack, and leaves more values on it than there were.
const FOREIGN_CALLS: [Patch; 6] = [
    // The callback also looks in the built-in modules. If it finds nothing, the
    // VM would do so again, and store a pointer of another kind.
    (
        "  if (method == NULL)\n  {\n#if WREN_OPT_META",
        1,
        "  if (false)\n  {\n#if WREN_OPT_META",
    ),
    ("  foreign(vm);\n", 1, "  shimCallForeign(vm, foreign);\n"),
    (
        "  method->as.foreign(vm);\n",
        1,
        "  int numSlots = (int)(fiber->stackTop - stack);
  shimCallForeign(vm, method->as.foreign);
  fiber->stackTop = vm->apiStack + numSlots;\n",
    ),
    (
        "callForeign(vm, fiber, method->as.foreign, numArgs);\n",
        1,
        "callForeign(vm, fiber, method->as.foreign, numArgs);
          stackStart = frame->stackStart;\n",
    ),
    (
        "createForeign(vm, fiber, stackStart);\n",
        1,
        "createForeign(vm, fiber, stackStart);
      stackStart = frame->stackStart;\n",
    ),
    // The garbage collector looks at all slots, so new ones need a value.
    (
        "  vm->fiber->stackTop = vm->apiStack + numSlots;\n",
        1,
        "  while (vm->fiber->stackTop < vm->apiStack + numSlots)
  {
    *vm->fiber->stackTop++ = NULL_VAL;
  }\n",
    ),
];

/// Finalizers run in the middle of a garbage collection.
const FINALIZERS: Patch = (
    "  finalizer(foreign->data);\n",
    1,
    "  shimFinalize(vm, finalizer, foreign->data);\n",
);

/// Hooks for the debugger, which are called before each instruction and before
/// a runtime error unwinds the stack.
const DEBUG_HOOKS: [Patch; 4] = [
    (
        "static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)",
        1,
        "typedef void (*WrenDebugHookFn)(WrenVM* vm, ObjFiber* fiber, uint8_t* ip);
static WrenDebugHookFn wrenDebugHook = NULL;
void shimSetDebugHook(WrenDebugHookFn fn) { wrenDebugHook = fn; }

typedef void (*WrenDebugErrorHookFn)(WrenVM* vm, ObjFiber* fiber);
static WrenDebugErrorHookFn wrenDebugErrorHook = NULL;
void shimSetDebugErrorHook(WrenDebugErrorHookFn fn) { wrenDebugErrorHook = fn; }

static WrenInterpretResult runInterpreter(WrenVM* vm, register ObjFiber* fiber)",
    ),
    (
        "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)
  #endif",
        1,
        "    #define DEBUG_TRACE_INSTRUCTIONS() do { } while (false)
  #endif

  #define DEBUG_HOOK()                                                         \\
      do                                                                       \\
      {                                                                        \\
        if (wrenDebugHook != NULL)                                             \\
        {                                                                      \\
          STORE_FRAME();                                                       \\
          wrenDebugHook(vm, fiber, ip);                                        \\
        }                                                                      \\
      } while (false)
  #define DEBUG_ERROR_HOOK()                                                   \\
      do                                                                       \\
      {                                                                        \\
        if (wrenDebugErrorHook != NULL) wrenDebugErrorHook(vm, fiber);         \\
      } while (false)",
    ),
    // There is one loop for compilers with computed gotos, and one for others.
    (
        "DEBUG_TRACE_INSTRUCTIONS();",
        2,
        "DEBUG_TRACE_INSTRUCTIONS(); DEBUG_HOOK();",
    ),
    // In the RUNTIME_ERROR macro.
    (
        "runtimeError(vm);",
        1,
        "DEBUG_ERROR_HOOK(); runtimeError(vm);",
    ),
];

/// Changes to `wren_core.c`, for what scripts can pass to the core library.
const CORE_CHECKS: [Patch; 2] = [
    // The NaNs that `strtod` makes from strings such as `nan(0x4000000000001)`
    // have the bits of other values, or of pointers to objects.
    (
        "  double number = strtod(string->value, &end);\n",
        1,
        "  double number = strtod(string->value, &end);
  if (isnan(number)) number = WREN_DOUBLE_NAN;\n",
    ),
    // Scripts can call private methods.
    (
        "DEF_PRIMITIVE(system_writeString)\n{\n",
        1,
        "DEF_PRIMITIVE(system_writeString)
{
  if (!validateString(vm, args[1], \"Argument\")) return false;\n",
    ),
];

/// A change to `wren_debug.c`: `transferError` makes a fiber fail that has not run
/// anything yet.
const FIBER_LINES: Patch = (
    "    int line = fn->debug->sourceLines.data[frame->ip - fn->code.data - 1];\n",
    1,
    "    int offset = (int)(frame->ip - fn->code.data);
    int line = fn->debug->sourceLines.data[offset == 0 ? 0 : offset - 1];\n",
);

/// Changes to `wren_value.c`: the table to find a string has no room for the byte
/// 255.
const FIND_BYTES: [Patch; 2] = [
    (
        "  uint32_t shift[UINT8_MAX];\n",
        1,
        "  uint32_t shift[UINT8_MAX + 1];\n",
    ),
    ("index < UINT8_MAX;", 1, "index <= UINT8_MAX;"),
];

/// This has to be in `wren_vm.c` because `runInterpreter` is static.
const RUN_CLOSURE: &str = "
// Runs a function without parameters on a new fiber.
WrenInterpretResult shimRunClosure(WrenVM* vm, ObjFn* fn)
{
  wrenPushRoot(vm, (Obj*)fn);
  ObjClosure* closure = wrenNewClosure(vm, fn);
  wrenPushRoot(vm, (Obj*)closure);
  ObjFiber* fiber = wrenNewFiber(vm, closure);
  wrenPopRoot(vm); // closure.
  wrenPopRoot(vm); // fn.

  vm->fiber = fiber;
  vm->apiStack = NULL;
  return runInterpreter(vm, fiber);
}
";

/// Write a copy of `file` with the changes, and `added` at the end, to `out`.
fn patched_copy(file: &Path, out: &Path, patches: &[Patch], added: &str) -> PathBuf {
    // Git can check out files with other line endings, which the patches would not
    // match.
    let mut source = fs::read_to_string(file).unwrap().replace("\r\n", "\n");
    for (code, count, replacement) in patches {
        let found = source.matches(code).count();
        let file = file.display();
        assert_eq!(found, *count, "{file} has changed. Not found: {code}");
        source = source.replace(code, replacement);
    }
    let copy = out.join(file.file_name().unwrap());
    fs::write(&copy, format!("#include \"shim.h\"\n{source}{added}")).unwrap();
    copy
}
