//! Random modules that import each other.

use std::fmt::Write as _;

use crate::Generator;

/// Modules 1 to 5 exist.
const NAMES: [&str; 8] = ["m1", "m2", "m3", "m4", "m5", "m1", "main", "missing"];

/// The parts of a program: the main module, and the others.
pub fn program(seed: u64) -> Vec<String> {
    let mut generator = Generator {
        state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
    };
    let mut parts = vec![format!(
        "System.print(\"start\")\n{}",
        module(&mut generator)
    )];
    for name in &NAMES[..5] {
        parts.push(format!("\x01{name}\n{}", module(&mut generator)));
    }
    parts
}

fn module(generator: &mut Generator) -> String {
    // Upstream crashes if it looks for a variable before any import.
    let mut source = String::from("import \"meta\" for Meta\nvar A = [1]\n");
    for number in 0..2 + generator.below(5) {
        let statement = statement(generator, number);
        writeln!(source, "{statement}").unwrap();
    }
    source + "var B = [2, A]\nvar C = 3\nSystem.print(\"end\")\n"
}

fn statement(generator: &mut Generator, number: usize) -> String {
    let last = if generator.below(8) == 0 { 8 } else { 7 };
    let name = NAMES[generator.below(last)];
    let variable = generator.pick(&["A", "A", "A", "B", "B", "C", "List", "D"]);
    let import = format!("import \"{name}\" for {variable} as X{number}\nSystem.print(X{number})");
    match generator.below(40) {
        0..=5 => format!("import \"{name}\""),
        6..=17 => import,
        18..=21 => format!(
            "var f{number} = Fn.new {{|a, b|\nvar c = [a]\n{import}\nreturn [a, b, c, X{number}]\n}}\n\
             System.print(f{number}.call(1, 2))"
        ),
        22..=25 => format!(
            "class K{number} {{\nstatic f(a) {{\n{import}\nreturn Fn.new {{ X{number} = [a, X{number}] }}\n}}\n}}\n\
             System.print([K{number}.f(3).call(), 4])"
        ),
        26..=28 => format!("for (i in 1..3) {{\nvar x = [i]\n{import}\nSystem.print(x)\n}}"),
        29..=31 => format!("Meta.eval(\"import \\\"{name}\\\" for {variable} as Y{number}\\nSystem.print(Y{number})\")"),
        32..=33 => format!(
            "var g{number} = Meta.compileExpression(\"[A, Fn.new {{|x| x + {number}.25 }}.call(1)]\")\n\
             System.print(g{number}.call())"
        ),
        34..=35 => format!("System.print(Meta.getModuleVariables(\"{name}\")[-3..-1])"),
        36 => "return 5".into(),
        37 => "null.oops".into(),
        38 => "var = 1".into(),
        _ => "A.add(A.count)".into(),
    }
}
