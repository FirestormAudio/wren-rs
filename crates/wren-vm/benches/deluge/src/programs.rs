//! What is measured, and how it differs from upstream's benchmarks.

use alloc::string::String;

pub struct Program {
    pub name: &'static str,
    /// How often each VM runs it.
    pub runs: usize,
    source: &'static str,
    /// Texts to replace, to make it fit the Deluge.
    scaled: &'static [(&'static str, &'static str)],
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

pub const PROGRAMS: [Program; 9] = [
    Program {
        name: "fib",
        runs: 5,
        source: upstream!("fib"),
        scaled: &[("Fib.get(28)", "Fib.get(25)")],
    },
    // The list has to fit in SRAM, also while it is copied to grow. That makes
    // it short, so it runs more often.
    Program {
        name: "for",
        runs: 15,
        source: upstream!("for"),
        scaled: &[("0...1000000", "0...60000")],
    },
    Program {
        name: "method_call",
        runs: 5,
        source: upstream!("method_call"),
        scaled: &[("var n = 100000", "var n = 40000")],
    },
    Program {
        name: "binary_trees",
        runs: 5,
        source: upstream!("binary_trees"),
        scaled: &[("var maxDepth = 12", "var maxDepth = 10")],
    },
    Program {
        name: "delta_blue",
        runs: 5,
        source: upstream!("delta_blue"),
        scaled: &[],
    },
    Program {
        name: "map_numeric",
        runs: 15,
        source: upstream!("map_numeric"),
        scaled: &[("2000000", "20000")],
    },
    Program {
        name: "map_string",
        runs: 15,
        source: upstream!("map_string"),
        scaled: &[("in animals", "in animals[0...10]")],
    },
    // Upstream's benchmark creates many fibers, but switches only twice in each.
    Program {
        name: "fibers",
        runs: 15,
        source: upstream!("fibers"),
        scaled: &[("100000)", "2000)"), ("99999", "1999")],
    },
    Program {
        name: "yield",
        runs: 5,
        source: "
var fiber = Fiber.new {
  var i = 0
  while (true) i = i + Fiber.yield(i)
}
var sum = fiber.call()
for (i in 0...100000) sum = sum + fiber.call(1)
System.print(sum)
",
        scaled: &[],
    },
];

impl Program {
    /// The source code that both VMs run.
    pub fn source(&self) -> String {
        let mut source = String::from(self.source);
        for (from, to) in self.scaled {
            assert!(source.contains(from), "{from}");
            source = source.replace(from, to);
        }
        source
    }
}
