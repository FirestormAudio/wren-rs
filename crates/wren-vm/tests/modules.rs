//! Importing modules, and the modules `meta` and `random`. Each script runs
//! normally and with as many garbage collections as possible, and both must do the
//! same.

use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;

use wren_vm::{Config, Error, RuntimeError, Vm};

type Output = Rc<RefCell<Vec<u8>>>;

/// Can load these modules. A name with `?` can't be resolved, and otherwise its
/// part after the last `/` counts. Prints the lines of compile errors.
fn vm(modules: &[(&str, &str)], config: Config) -> (Vm, Output) {
    let modules: Vec<_> = modules
        .iter()
        .map(|&(name, source)| (name.to_string(), source.to_string()))
        .collect();
    let output = Output::default();
    let (printed, errors) = (output.clone(), output.clone());
    let vm = Vm::new(Config {
        write: Box::new(move |text| printed.borrow_mut().extend_from_slice(text)),
        resolve_module: Some(Box::new(|_, name| {
            (!name.contains('?')).then(|| name.rsplit('/').next().unwrap().into())
        })),
        load_module: Some(Box::new(move |name| {
            let found = modules.iter().find(|module| module.0 == name);
            found.map(|module| module.1.clone())
        })),
        compile_error: Box::new(move |error| {
            let line = error.line(&error.diagnostics[0]);
            let text = format!("{} does not compile: line {line}\n", error.module);
            errors.borrow_mut().extend_from_slice(text.as_bytes());
        }),
        ..config
    });
    (vm, output)
}

fn take(output: &Output) -> String {
    let output = String::from_utf8(output.take()).unwrap();
    output.trim_end().replace('\n', " ")
}

/// What the script prints, separated by spaces, and the error it ends with.
fn try_run(modules: &[(&str, &str)], source: &str) -> (String, Result<(), RuntimeError>) {
    let always_collect = Config {
        initial_heap_size: 0,
        min_heap_size: 0,
        heap_growth_percent: 0,
        ..Config::default()
    };
    let [normal, collecting] = [Config::default(), always_collect].map(|config| {
        let (mut vm, output) = vm(modules, config);
        let result = match vm.interpret("main", source) {
            Ok(()) => Ok(()),
            Err(Error::Runtime(error)) => Err(error),
            Err(error) => panic!("{error}"),
        };
        let printed = take(&output);
        // The VM still works.
        vm.interpret("main", "System.print(1 + 2)").unwrap();
        assert_eq!(take(&output), "3");
        (printed, result)
    });
    assert_eq!(format!("{normal:?}"), format!("{collecting:?}"));
    normal
}

fn run(modules: &[(&str, &str)], source: &str) -> String {
    let (output, result) = try_run(modules, source);
    if let Err(error) = result {
        panic!("{error}");
    }
    output
}

fn fail(modules: &[(&str, &str)], source: &str) -> RuntimeError {
    try_run(modules, source).1.expect_err("it should fail")
}

fn trace(error: &RuntimeError) -> Vec<String> {
    let calls = error.trace.iter();
    calls
        .map(|call| format!("{} {} {}", call.module, call.line, call.function))
        .collect()
}

// ── Imports ────────────────────────────────────────────────────────────

#[test]
fn a_module_runs_once_and_shares_its_variables() {
    let modules = [
        ("a", "System.print(\"a\")\nvar List2 = [1]"),
        (
            "b",
            "import \"a\" for List2\nSystem.print(\"b\")\nList2.add(2)",
        ),
    ];
    let source = "
        import \"a\"
        import \"b\"
        import \"x/a\" for List2 as L, List2
        System.print([L, List2, Object.same(L, List2)])";
    assert_eq!(run(&modules, source), "a b [[1, 2], [1, 2], true]");
}

#[test]
fn modules_can_import_each_other() {
    let modules = [
        (
            "a",
            "var A = 1\nimport \"b\" for B\nvar C = A + B\nSystem.print(C)",
        ),
        (
            "b",
            "import \"a\" for A, C\nvar B = 10\nSystem.print([A, C])",
        ),
    ];
    let source = "import \"a\" for C\nimport \"b\" for B\nSystem.print([B, C])";
    assert_eq!(run(&modules, source), "[1, null] 11 [10, 11]");
}

#[test]
fn the_main_module_can_be_imported() {
    let modules = [("a", "import \"main\" for X, Y\nSystem.print([X, Y])")];
    let source = "var X = 1\nimport \"a\"\nvar Y = 2";
    assert_eq!(run(&modules, source), "[1, null]");
}

#[test]
fn functions_can_import() {
    let modules = [("a", "var A = [1]\nvar Unused = [2]")];
    let source = "
        class C {
          construct new() {
            import \"a\" for A
            _a = A
          }
          a { _a }
          static get(x) {
            var before = [x, x + 1]
            import \"a\" for A, Unused as B
            return Fn.new { [before, A, B, B = x] }
          }
        }
        var f = C.get(5)
        C.get(6)
        System.print([f.call(), f.call(), C.new().a])";
    assert_eq!(
        run(&modules, source),
        "[[[5, 6], [1], [2], 5], [[5, 6], [1], 5, 5], [1]]"
    );
}

#[test]
fn an_import_keeps_the_values_around_it() {
    // More variables than instructions can address.
    for count in [1, 100, 250, 251, 252, 253, 254, 255] {
        let mut module = String::from("System.print({\nvar x = 0\n");
        let mut source = String::from("Fn.new {\n");
        for i in 0..count {
            writeln!(source, "var v{i} = {i}").unwrap();
        }
        let mut expression = String::from("0");
        for i in 0..count.min(250) {
            writeln!(module, "var w{i} = -1").unwrap();
            write!(expression, " + v{i}").unwrap();
        }
        // The function returns the last expression.
        module = module.replace("System.print({", "Fn.new {") + "}.call()\nvar A = 0";
        writeln!(
            source,
            "import \"a\"\nSystem.print({expression})\n}}.call()"
        )
        .unwrap();
        let sum: usize = (0..count.min(250)).sum();
        assert_eq!(run(&[("a", &module)], &source), sum.to_string(), "{count}");
    }
}

#[test]
fn an_import_after_loaded_code_runs_the_right_code() {
    // The program grows while functions of it are running.
    let big = (0..500).fold(String::from("var A = 1\n"), |source, i| {
        source + &format!("A = A + {i}.5 * 2\nvar S{i} = \"s{i}\"\n")
    });
    let source = "
        var total = 0
        for (i in 1..3) {
          var local = \"local %(i)\"
          import \"big\" for A, S499
          total = total + A
          System.print([local, S499, total])
        }";
    assert_eq!(
        run(&[("big", &big)], source),
        "[local 1, s499, 250001] [local 2, s499, 500002] [local 3, s499, 750003]"
    );
}

#[test]
fn a_module_can_return_early() {
    let modules = [("a", "var A = 1\nreturn 5\nA = 2"), ("b", "var A = 3")];
    let source = "import \"a\"\nimport \"a\" for A\nSystem.print(A)";
    assert_eq!(run(&modules, source), "1");
    // In upstream, only the end of a module makes it the one to get variables from.
    let source = "import \"b\"\nimport \"a\" for A\nSystem.print(A)";
    assert_eq!(run(&modules, source), "3");
}

#[test]
fn a_new_module_has_the_core_variables() {
    let modules = [
        ("a", "System.print([1, Num, Sequence])\nvar x = 1"),
        ("b", "System.print(x)"),
    ];
    let (output, result) = try_run(&modules, "import \"a\"\nimport \"b\"");
    assert_eq!(output, "[1, Num, Sequence] b does not compile: line 1");
    assert_eq!(result.unwrap_err().message, "Could not compile module 'b'.");
}

#[test]
fn failed_imports_are_errors() {
    let modules = [("a", "var A"), ("bad", "\nvar = 1")];
    for (source, message) in [
        ("import \"x/none\"", "Could not load module 'none'."),
        (
            "import \"what?\"",
            "Could not resolve module 'what?' imported from 'main'.",
        ),
        ("import \"bad\"", "Could not compile module 'bad'."),
        (
            "import \"a\" for A, B",
            "Could not find a variable named 'B' in module 'a'.",
        ),
    ] {
        let error = fail(&modules, &format!("\n{source}"));
        assert_eq!(error.message, message);
        assert_eq!(trace(&error), ["main 2 (script)"]);
    }
    assert_eq!(
        try_run(&modules, "import \"bad\"").0,
        "bad does not compile: line 2"
    );
}

#[test]
fn an_error_in_a_module_has_the_imports_in_its_trace() {
    let modules = [
        ("a", "\nimport \"b\""),
        ("b", "class B {\nstatic f() {\nnull.oops\n}\n}\nB.f()"),
    ];
    let error = fail(
        &modules,
        "class A {\nstatic f() {\nimport \"a\"\n}\n}\nA.f()",
    );
    assert_eq!(error.message, "Null does not implement 'oops'.");
    assert_eq!(
        trace(&error),
        [
            "b 3 f()",
            "b 6 (script)",
            "a 2 (script)",
            "main 3 f()",
            "main 6 (script)"
        ]
    );
}

#[test]
fn a_module_that_failed_is_loaded() {
    for (module, first) in [
        (
            "var A = 1\nnull.oops\nA = 2",
            "Null does not implement 'oops'.",
        ),
        ("var A = 1\nvar B = C", "Could not compile module 'a'."),
    ] {
        let (mut vm, output) = vm(&[("a", module)], Config::default());
        let Err(Error::Runtime(error)) = vm.interpret("main", "import \"a\"") else {
            panic!("it should fail");
        };
        assert_eq!(error.message, first);
        output.take();
        vm.interpret("main", "import \"a\"\nSystem.print(2)")
            .unwrap();
        assert_eq!(take(&output), "2");
    }
}

#[test]
fn a_long_chain_of_imports_is_limited_by_the_call_depth() {
    let load = |last: usize| {
        move |name: &str| {
            let number: usize = name.parse().unwrap();
            Some(if number == last {
                String::new()
            } else {
                format!("import \"{}\"", number + 1)
            })
        }
    };
    let run = move |last, max_call_depth| {
        let mut vm = Vm::new(Config {
            load_module: Some(Box::new(load(last))),
            max_call_depth,
            ..Config::default()
        });
        let result = vm.interpret("main", "import \"1\"");
        result.map_err(|error| error.to_string())
    };
    // In a thread whose stack would not be large enough for much recursion.
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    let thread = thread.spawn(move || {
        assert_eq!(run(3000, 3000), Ok(()));
        let error = run(3000, 2999).unwrap_err();
        assert!(error.starts_with("Stack overflow.\n[2999 line 1]"));
    });
    thread.unwrap().join().unwrap();
}

#[test]
fn without_a_loader_there_are_only_built_in_modules() {
    let mut vm = Vm::new(Config::default());
    let error = vm.interpret("main", "import \"./a\" for A").unwrap_err();
    assert_eq!(
        error.to_string(),
        "Could not load module './a'.\n[main line 1] in (script)"
    );
}

// ── Foreign classes and methods ────────────────────────────────────────

#[cfg(feature = "random")]
const RANDOM: &str = "foreign class Random {
    construct new() {}
    foreign float()
}";

#[test]
#[cfg(feature = "random")]
fn foreign_methods_of_built_in_modules_are_not_for_others() {
    let error = "Could not find foreign method 'float()' for class Random in module";
    let import = "import \"a\" for Random";
    let message = fail(&[("a", RANDOM)], import).message;
    assert_eq!(message, format!("{error} 'a'."));
    // Not even with the same name.
    let message = fail(&[("random", RANDOM)], "import \"random\"").message;
    assert_eq!(message, format!("{error} 'random'."));
    let (mut vm, _) = vm(&[], Config::default());
    vm.interpret("main", "import \"random\"").unwrap();
    let text = vm.interpret("random", &format!("{{\n{RANDOM}\n}}"));
    let text = text.unwrap_err().to_string();
    assert!(text.starts_with(&format!("{error} 'random'.")), "{text}");

    let source = "class Meta {\nforeign static compile_(a, b, c)\n}";
    assert_eq!(
        fail(&[], source).message,
        "Could not find foreign method 'compile_(_,_,_)' for class Meta metaclass in module 'main'."
    );
}

#[test]
fn an_unknown_foreign_class_has_no_objects() {
    let source = "foreign class A {\nconstruct new(a) {}\nstatic b { 1 }\n}\nSystem.print(A.b)\n";
    assert_eq!(run(&[], source), "1");
    let error = fail(&[], &format!("{source}A.new(2)"));
    assert_eq!(error.message, "Could not find foreign class 'A'.");
    assert_eq!(trace(&error), ["main 2 new(_)", "main 6 (script)"]);
}

#[test]
fn foreign_classes_have_no_fields_and_no_subclasses() {
    for (source, message) in [
        (
            "foreign class A {}\nclass B is A {}",
            "Class 'B' cannot inherit from foreign class 'A'.",
        ),
        (
            "foreign class A {}\nforeign class B is A {}",
            "Class 'B' cannot inherit from foreign class 'A'.",
        ),
        (
            "class A {\nf { _f }\n}\nforeign class B is A {}",
            "Foreign class 'B' may not inherit from a class with fields.",
        ),
        (
            "foreign class B is Num {}",
            "Class 'B' cannot inherit from built-in class 'Num'.",
        ),
        (
            "foreign class B is 1 {}",
            "Class 'B' cannot inherit from a non-class object.",
        ),
    ] {
        assert_eq!(fail(&[], source).message, message);
    }
}

// ── meta ───────────────────────────────────────────────────────────────

#[cfg(feature = "meta")]
mod meta {
    use super::*;

    #[test]
    fn compiled_code_runs_in_the_module_of_the_caller() {
        let modules = [(
            "a",
            "import \"meta\" for Meta\nvar x = \"in a\"\nclass A {
              static eval(code) { Meta.eval(code) }
              static get(code) { Meta.compileExpression(code).call() }
            }",
        )];
        let source = "
            import \"meta\" for Meta
            import \"a\" for A
            var x = \"in main\"
            Meta.eval(\"System.print(x)\")
            A.eval(\"System.print(x)\")
            A.eval(\"x = 5\\nvar Y = 6\\nclass C {\\nstatic z { Y + 1 }\\n}\")
            System.print([x, A.get(\"[x, Y, C.z]\")])
            var f = Meta.compile(\"x = 7\\nreturn 8\")
            System.print([x, f.arity, f.call(), x])
            System.print(Meta.compileExpression(\"Fn.new {|a| a + x }\").call().call(1))";
        assert_eq!(
            run(&modules, source),
            "in main in a [in main, [5, 6, 7]] [in main, 0, 8, 7] 8"
        );
    }

    #[test]
    fn code_can_be_compiled_while_functions_run() {
        let source = "
            import \"meta\" for Meta
            var fns = []
            var sum = 0
            for (i in 1..300) {
              var before = [i]
              fns.add(Meta.compileExpression(\"[%(i), %(i) + %(i).5, \\\"%(i)\\\"]\"))
              Meta.eval(\"var v%(i) = %(i)\\nsum = sum + v%(i)\")
              if (before[0] != i) System.print(\"wrong\")
            }
            System.print([sum, fns[0].call(), fns[299].call()])";
        assert_eq!(run(&[], source), "[45150, [1, 2.5, 1], [300, 600.5, 300]]");
    }

    #[test]
    fn code_that_does_not_compile_is_null() {
        let import = "import \"meta\" for Meta\n";
        for (method, code) in [
            ("compileExpression", "1 +"),
            ("compileExpression", "var y = 1"),
            ("compileExpression", "1 2"),
            ("compileExpression", ""),
            ("compile", "nope"),
            ("compile", "var = 2"),
        ] {
            let source = format!("{import}System.print(Meta.{method}(\"{code}\"))");
            let expected = "main does not compile: line 1 null";
            assert_eq!(run(&[], &source), expected, "{method} {code}");
        }
        let (output, result) = try_run(&[], &format!("{import}Meta.eval(\"1 +\")"));
        assert_eq!(output, "");
        let error = result.unwrap_err();
        assert_eq!(error.message, "Could not compile source code.");
        assert_eq!(trace(&error), ["meta 15 eval(_)", "main 2 (script)"]);
    }

    #[test]
    fn errors_in_compiled_code_have_a_trace() {
        let source = "import \"meta\" for Meta\n\nMeta.eval(\"\\n\\nnull.oops\")";
        let error = fail(&[], source);
        assert_eq!(
            trace(&error),
            ["main 3 (script)", "meta 17 eval(_)", "main 3 (script)"]
        );
    }

    #[test]
    fn module_variables_are_listed_in_order() {
        let modules = [("a", "import \"meta\" for Meta\nvar x\nvar y")];
        let source = "
            import \"meta\" for Meta
            import \"a\"
            var names = Meta.getModuleVariables(\"a\")
            System.print(names[-3..-1])
            System.print(names.contains(\"Object\") && !names.contains(\"names\"))
            System.print(Meta.getModuleVariables(\"main\").contains(\"later\"))
            var later = 1";
        assert_eq!(run(&modules, source), "[Meta, x, y] true true");
        let source = "import \"meta\" for Meta\nMeta.getModuleVariables(\"b\")";
        assert_eq!(
            fail(&modules, source).message,
            "Could not find a module named 'b'."
        );
    }

    #[test]
    fn private_methods_check_their_arguments() {
        for (call, message) in [
            (
                "Fn.new { Meta.compile_(1, true, true) }.call()",
                "Source code must be a string.",
            ),
            (
                "Meta.compile_(\"1\", true, true)",
                "This has to be called from a method.",
            ),
            (
                "Meta.getModuleVariables_([])",
                "Module name must be a string.",
            ),
        ] {
            let source = format!("import \"meta\" for Meta\n{call}");
            assert_eq!(fail(&[], &source).message, message, "{call}");
        }
        // The class has no foreign methods of its own.
        let source = "import \"meta\" for Meta\nclass A is Meta {}\nA.compile_(\"1\", true, true)";
        assert_eq!(
            fail(&[], source).message,
            "A metaclass does not implement 'compile_(_,_,_)'."
        );
    }
}

// ── random ─────────────────────────────────────────────────────────────

#[cfg(feature = "random")]
mod random {
    use super::*;

    #[test]
    fn a_seed_gives_the_numbers_of_upstream() {
        let source = "
            import \"random\" for Random
            for (seed in [0, 1, 42, 123, 4294967295, 4294967296, -1, 1.9, 1e20, -1e20, 0/0,
                [1, 2, 3], [-1, 1e20, 0.5]]) {
              var r = Random.new(seed)
              System.print(\"%(r.int()) %(r.int()) %(r.float())\")
            }";
        assert_eq!(
            run(&[], source),
            "1887882396 845037701 0.28726735351436 \
             1887882396 845037701 0.28726735351436 \
             1999102467 554368451 0.10826520282467 \
             4233976191 3365541850 0.77744624945786 \
             155457047 1262158795 0.44064243457668 \
             1887882396 845037701 0.28726735351436 \
             155457047 1262158795 0.44064243457668 \
             1887882396 845037701 0.28726735351436 \
             1887882396 845037701 0.28726735351436 \
             1887882396 845037701 0.28726735351436 \
             1887882396 845037701 0.28726735351436 \
             269221892 806617100 0.13372809632088 \
             3625463075 3375368448 0.14843940737774"
        );
    }

    #[test]
    fn numbers_are_in_the_range() {
        let source = "
            import \"random\" for Random
            var r = Random.new([-1, 1e20, 0.5])
            r.int()
            r.int()
            r.float()
            var l = (0...10).toList
            r.shuffle(l)
            System.print(l)
            System.print(r.sample(l))
            System.print(r.sample(l, 5))
            System.print([r.int(7), r.int(-5, 7), r.float(3), r.float(3, 5)])";
        assert_eq!(
            run(&[], source),
            "[1, 4, 9, 3, 0, 8, 2, 5, 6, 7] 7 [9, 2, 0, 5, 7] \
             [2, -5, 0.097848928343892, 3.0537690393419]"
        );
    }

    #[test]
    fn generators_without_a_seed_differ() {
        let source = "
            import \"random\" for Random
            var numbers = []
            for (i in 1..50) {
              var r = Random.new()
              for (j in 1..2) {
                var number = r.int()
                if (numbers.contains(number)) System.print(\"again\")
                numbers.add(number)
              }
            }
            System.print(numbers.count)";
        assert_eq!(run(&[], source), "100");
        // The clock makes a difference as well.
        let first = [|| 1.0, || 2.0].map(|clock: fn() -> f64| {
            let config = Config {
                clock,
                ..Config::default()
            };
            let (mut vm, output) = vm(&[], config);
            let source = "import \"random\" for Random\nSystem.print(Random.new().int())";
            vm.interpret("main", source).unwrap();
            take(&output)
        });
        assert_ne!(first[0], first[1]);
    }

    #[test]
    fn generators_are_objects() {
        let source = "
            import \"random\" for Random
            var a = Random.new(1)
            var b = Random.new(1)
            System.print([a, a is Random, a.type, a == a, a == b, a != b, !a])
            var f = Fn.new { a.int() }
            System.print([f.call() == b.int(), a.int() == b.int()])";
        assert_eq!(
            run(&[], source),
            "[instance of Random, true, Random, true, false, true, false] [true, true]"
        );
    }

    #[test]
    fn wrong_seeds_and_receivers_are_errors() {
        for (code, message) in [
            (
                "Random.new(\"x\")",
                "Sequence elements must all be numbers.",
            ),
            ("Random.new([])", "Sequence cannot be empty."),
            (
                "Random.new(true)",
                "Seed must be a number or a sequence of numbers.",
            ),
            ("Random.new(1).seed_(\"x\")", "Seed must be a number."),
            (
                "Random.new(1).seed_(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, null)",
                "Seed must be a number.",
            ),
            (
                "class A is Random {}",
                "Class 'A' cannot inherit from foreign class 'Random'.",
            ),
            (
                "Random.float()",
                "Random metaclass does not implement 'float()'.",
            ),
            ("Random.new(1).sample([])", "Not enough elements to sample."),
            (
                "Random.new(1).sample([1], 2)",
                "Not enough elements to sample.",
            ),
        ] {
            let source = format!("import \"random\" for Random\n{code}");
            assert_eq!(fail(&[], &source).message, message, "{code}");
        }
    }

    #[test]
    fn foreign_methods_can_be_called_with_far_slots() {
        let mut source = String::from("import \"random\" for Random\nFn.new {\n");
        for i in 0..250 {
            writeln!(source, "var v{i} = {i}").unwrap();
        }
        source += "var r = Random.new(42)
            System.print([v1, v2, v3, [v4, v5, v6, [v7, v8, r.int(), v249]]])
            }.call()";
        assert_eq!(
            run(&[], &source),
            "[1, 2, 3, [4, 5, 6, [7, 8, 1999102467, 249]]]"
        );
    }

    #[test]
    fn garbage_generators_are_freed() {
        let source = "
            import \"random\" for Random
            var r
            for (i in 1..20000) r = Random.new([i])
            System.print(r.int() >= 0)";
        let (mut vm, output) = vm(
            &[],
            Config {
                max_heap_size: 500_000,
                ..Config::default()
            },
        );
        vm.interpret("main", source).unwrap();
        assert_eq!(take(&output), "true");
        assert!(vm.stats().collections > 10);
    }
}

/// What the first two generators without a seed return.
#[cfg(feature = "random")]
fn random_numbers(config: Config) -> [f64; 2] {
    let mut vm = Vm::new(config);
    let source = "import \"random\" for Random
        var a = Random.new().float()
        var b = Random.new().float()";
    vm.interpret("main", source).unwrap();
    ["a", "b"].map(|name| vm.variable("main", name).unwrap().to().unwrap())
}

#[cfg(feature = "random")]
#[test]
fn the_seed_decides_the_random_numbers() {
    let numbers = |random_seed, clock| {
        random_numbers(Config {
            random_seed: Some(random_seed),
            clock,
            ..Config::default()
        })
    };
    let first = numbers(1, || 0.0);
    assert_ne!(first[0], first[1]);
    assert_eq!(numbers(1, || 5.0), first);
    assert_ne!(numbers(2, || 0.0), first);
}

#[cfg(all(feature = "random", feature = "std"))]
#[test]
fn random_numbers_need_no_clock() {
    assert_ne!(
        random_numbers(Config::default()),
        random_numbers(Config::default())
    );
}
