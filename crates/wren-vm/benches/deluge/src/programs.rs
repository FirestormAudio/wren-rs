//! What is measured, and how it differs from upstream's benchmarks.

use alloc::string::String;

pub struct Program {
    pub name: &'static str,
    /// How often each VM runs it.
    pub runs: usize,
    source: &'static str,
    /// Text to replace, to make it fit the Deluge.
    scaled: (&'static str, &'static str),
}

macro_rules! upstream {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../ext/wren/test/benchmark/",
            $name,
            ".wren"
        ))
    };
}

pub const PROGRAMS: [Program; 4] = [
    Program {
        name: "fib",
        runs: 5,
        source: upstream!("fib"),
        scaled: ("Fib.get(28)", "Fib.get(25)"),
    },
    // The list has to fit in SRAM, also while it is copied to grow. That makes
    // it short, so it runs more often.
    Program {
        name: "for",
        runs: 15,
        source: upstream!("for"),
        scaled: ("0...1000000", "0...60000"),
    },
    Program {
        name: "method_call",
        runs: 5,
        source: upstream!("method_call"),
        scaled: ("var n = 100000", "var n = 40000"),
    },
    Program {
        name: "binary_trees",
        runs: 5,
        source: upstream!("binary_trees"),
        scaled: ("var maxDepth = 12", "var maxDepth = 10"),
    },
];

impl Program {
    /// The source code that both VMs run.
    pub fn source(&self) -> String {
        let (from, to) = self.scaled;
        assert_eq!(self.source.matches(from).count(), 1, "{from}");
        self.source.replace(from, to)
    }
}
