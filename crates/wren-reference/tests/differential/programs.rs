//! Random programs.
//!
//! An error ends a program, so most expressions have the type that is needed.
//! The programs only loop over what is short, and keep their variables small, so
//! that almost all of them end soon.

use std::fmt::Write as _;

/// Whether upstream does the same as our VM with the bits of all numbers. C doesn't
/// define that for negative and very large ones, and ARM differs from x86-64.
const BITS_ARE_THE_SAME: bool = cfg!(target_arch = "x86_64");

/// Generates programs that all compile.
pub struct Programs {
    state: u64,
    /// Whether this is in a function that may be assigned to `f`. It must not call
    /// `f`, because that would never end.
    in_function: bool,
}

const DECLARATIONS: &str = "
import \"random\" for Random
import \"meta\" for Meta
class Shape {
  construct new(size) {
    _size = size
    __made = (__made == null) ? 1 : __made + 1
  }
  construct named(name, size) {
    _name = name
    _size = size
  }
  size { _size }
  size=(value) { _size = value }
  name { _name }
  describe() { \"%(_name) of %(_size)\" }
  scaled(by) { Shape.new(_size * by) }
  +(other) { Shape.new(_size + other.size) }
  ==(other) { other is Shape && _size == other.size }
  [index] { [_size, index] }
  [index]=(value) { _size = [index, value] }
  -  { Shape.new(-_size) }
  each(f) { f.call(this) }
  static made { __made }
  static apply(f, x) { f.call(x) }
}
class Square is Shape {
  construct new(side) {
    super(side)
    _side = side
  }
  size { _side * _side }
  describe() { \"square %(super.describe()) and %(super.size)\" }
  counter {
    var count = 0
    return Fn.new { count = count + _side }
  }
  toString { \"Square\" }
}
class Countdown is Sequence {
  construct new(from) { _from = from }
  iterate(i) { i == null ? _from : (i > 0 ? i - 1 : false) }
  iteratorValue(i) { i * 10 }
}
var n = 1
var m = 2.5
var s = \"text\"
var t = \"h\u{e9}llo w\u{f6}rld\"
var l = [1, 2, 3]
var k = [\"a\", \"b\"]
var d = {\"a\": 1, 2: \"b\"}
var p = Shape.new(3)
var q = Square.new(2)
var f = Fn.new {|x| x }
var x = null
var r = Random.new([1, 2])
";

const FIBER_DECLARATIONS: &str = "
import \"meta\" for Meta
var n = 1
var f0
var f1
var f2
var f3
var main = Fiber.current
var get = Fn.new { 0 }
var set = Fn.new {|x| x }
class Named is Sequence {
  construct new() { _name = \"name\" }
  name { Fiber.yield(_name) }
}
class Yields is Named {
  construct new() {
    super()
    _a = Fiber.yield(\"new\")
  }
  getter { _a }
  setter=(value) { _a = Fiber.yield(value) }
  [index] { [index, Fiber.yield(index), _a] }
  +(other) { [this.getter, Fiber.yield(other)] }
  name { [super.name, super.name] }
  toString { \"Yields %(Fiber.yield(9))\" }
  iterate(i) {
    Fiber.yield([\"iterate\", i])
    return i == null ? 1 : (i < 3 ? i + 1 : false)
  }
  iteratorValue(i) { [i, Fiber.yield(i)] }
  static down(depth) {
    var result = depth == 0 ? Fiber.yield(\"bottom\") : down(depth - 1)
    return [depth, result].count
  }
}
";

impl Programs {
    pub fn new(seed: u64) -> Self {
        // Spreads small seeds.
        Self {
            state: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
            in_function: false,
        }
    }

    /// A number below `bound` (xorshift64*).
    fn below(&mut self, bound: usize) -> usize {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let random = self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32;
        random as usize % bound
    }

    fn pick(&mut self, choices: &[&'static str]) -> &'static str {
        choices[self.below(choices.len())]
    }

    /// The parts of a program. It still compiles without some of those after the
    /// first.
    pub fn program(&mut self) -> Vec<String> {
        let mut parts = vec![DECLARATIONS.to_string()];
        for _ in 0..4 + self.below(12) {
            parts.push(self.statement(2));
        }
        parts.push("System.print([n, m, s, t, l, k, d, p.size, q.size, x])\n".into());
        parts
    }

    /// The parts of a program that does many different things with a map.
    pub fn map_program(&mut self) -> Vec<String> {
        let mut parts = vec!["var map = {}\nvar nan = 0/0\nvar r = null\n".to_string()];
        for _ in 0..40 + self.below(80) {
            parts.push(self.map_statement());
        }
        parts.push("System.print(map)\n".into());
        parts
    }

    /// The parts of a program with fibers that run each other in all possible ways.
    pub fn fiber_program(&mut self) -> Vec<String> {
        let mut parts = vec![FIBER_DECLARATIONS.to_string()];
        for number in 0..4 {
            parts.push(format!("f{number} = {}\n", self.fiber(2)));
        }
        for _ in 0..8 + self.below(20) {
            let statement = self.fiber_statement(1);
            // In the main fiber, an error or a yield ends the program.
            parts.push(if self.below(12) == 0 {
                statement
            } else {
                format!(
                    "{{\nvar fiber = Fiber.new {{\n{statement}}}\nfor (i in 1..5) {{\n\
                     if (!fiber.isDone) System.print([\"main\", fiber.try(i)])\n}}\n}}\n"
                )
            });
        }
        parts.push("System.print([n, f0.isDone, f1.isDone, f2.error, f3.error])\n".into());
        if self.below(2) == 0 {
            // Without transfers, upstream defines everything, see `compare`.
            for part in &mut parts {
                *part = part.replace(".transferError(", ".try(");
                *part = part.replace(".transfer(", ".call(");
            }
        }
        parts
    }

    /// Creates a fiber.
    fn fiber(&mut self, depth: usize) -> String {
        let parameter = self.pick(&["", "", "|n|", "|a|"]);
        let mut fiber = format!("Fiber.new {{{parameter}\n");
        for _ in 0..=self.below(6) {
            fiber += &self.fiber_statement(depth);
        }
        fiber + &format!("return {}\n}}", self.fiber_value())
    }

    fn fiber_value(&mut self) -> &'static str {
        self.pick(&[
            "n",
            "n + 1",
            "[n]",
            "\"text\"",
            "null",
            "false",
            "Fiber.yield(n)",
            "Fiber.yield()",
            "(1 + Fiber.yield(2))",
            "\"%(n) %(Fiber.yield(3)) %(n)\"",
            "[n, Fiber.yield(4), n = n + 1]",
            "get.call()",
            "Fiber.current.isDone",
        ])
    }

    fn fiber_statement(&mut self, depth: usize) -> String {
        let fiber = self.pick(&["f0", "f1", "f2", "f3", "main"]);
        let value = self.fiber_value();
        let next = depth.saturating_sub(1);
        match self.below(if depth == 0 { 15 } else { 24 }) {
            0..=1 => format!("n = {value}\nSystem.print(n)\n"),
            2..=6 => {
                let method = self.pick(&["call", "call", "try", "try", "try", "transfer"]);
                let argument = if self.below(2) == 0 { "" } else { value };
                // What a fiber gets that resumes itself is arbitrary in upstream.
                format!(
                    "System.print([\"{method}\", {fiber} == Fiber.current ? 0 : \
                     {fiber}.{method}({argument}), n])\n"
                )
            }
            7..=8 => format!("System.print([{fiber}.isDone, {fiber}.error])\n"),
            9 => match self.below(6) {
                0..=1 => format!(
                    "System.print({fiber}.transferError({}))\n",
                    ["[1]", "\"error\""][self.below(2)]
                ),
                2 => "Fiber.abort(\"aborted\")\n".into(),
                3 => format!("Fiber.abort({value})\n"),
                4 => "n.missing\n".into(),
                _ if self.below(4) == 0 => "System.print(Fiber.suspend())\n".into(),
                _ => "get.call(1).missing(2)\n".into(),
            },
            10 => "set.call(n)\nSystem.print(get.call())\n".into(),
            11 => format!(
                "System.print(Yields.down({}))\n",
                [2, 9, 40, 300][self.below(4)]
            ),
            12 => {
                let action = self.pick(&[
                    "Yields.new().getter",
                    "Yields.new().setter = 5",
                    "Yields.new()[7]",
                    "Yields.new() + 1",
                    "Yields.new().name",
                    "Yields.new().toString",
                    "Yields.new().map {|x| Fiber.yield(x) }.toList",
                    "Yields.new().where {|x| Fiber.yield(x) == null }.toList",
                    "[3, 1, 2, 5, 4].sort {|a, b| Fiber.yield([a, b]) ? a > b : a < b }",
                    "[1, 2].map {|x| f0 == Fiber.current ? x : f0.try(x) }.toList",
                ]);
                format!("System.print({action})\n")
            }
            13 => "Meta.eval(\"System.print(Fiber.yield(6))\")\n".into(),
            14 => format!("System.print({fiber} == Fiber.current)\n"),
            15..=16 => {
                let fiber = self.pick(&["f0", "f1", "f2", "f3"]);
                format!("{fiber} = {}\n", self.fiber(next))
            }
            17..=18 => {
                let sequence = self.pick(&["1..3", "Yields.new()", "[4, 5]"]);
                let jump = self.pick(&["break", "continue"]);
                format!(
                    "for (i in {sequence}) {{\nvar j = i\nget = Fn.new {{ [i, j] }}\n\
                     set = Fn.new {{|x| j = x }}\n{}if (j == 2) {jump}\n\
                     System.print([i, j, n])\n}}\n",
                    self.fiber_statement(next)
                )
            }
            19..=20 => {
                // The variables stay on the stack while others use them.
                let count = 1 + self.below(90);
                let mut block = String::from("{\n");
                for number in 0..count {
                    writeln!(block, "var v{number} = [{number}]").unwrap();
                }
                write!(
                    block,
                    "get = Fn.new {{ [v0, v{last}] }}\nset = Fn.new {{|x| v{last} = x }}\n\
                     {}{}System.print([v0, v{}, v{last}])\n}}\n",
                    self.fiber_statement(next),
                    self.fiber_statement(next),
                    count / 2,
                    last = count - 1
                )
                .unwrap();
                block
            }
            21 => format!("System.print({}.try())\n", self.fiber(next)),
            22 => format!("System.print({}.call(n))\n", self.fiber(next)),
            _ => format!(
                "System.print(Fn.new {{|n|\n{}return n\n}}.call(8))\n",
                self.fiber_statement(next)
            ),
        }
    }

    fn map_statement(&mut self) -> String {
        let key = self.constant_key();
        let loop_key = self.loop_key();
        let value = self.below(1000);
        match self.below(20) {
            0..=6 => format!("map[{key}] = {value}\n"),
            7..=9 => format!("System.print(map.remove({key}))\n"),
            10 => format!("System.print([map.containsKey({key}), map[{key}]])\n"),
            11..=12 => format!("for (i in 0...{}) map[{loop_key}] = i\n", self.below(100)),
            13..=14 => {
                let count = self.below(100);
                format!("for (i in 0...{count}) System.write(map.remove({loop_key}))\n")
            }
            15 => "System.print([map.count, map.keys.toList])\n".into(),
            // Remove most of the map.
            16 => format!(
                "r = map.keys.toList\nfor (k in r) if (map.count > {}) map.remove(k)\n",
                self.below(20)
            ),
            // Change the map during iteration.
            17..=18 => {
                let change = match self.below(4) {
                    0 => "map.remove(entry.key)".into(),
                    1 => format!("map.remove({loop_key})"),
                    2 if self.below(20) == 0 => "map.clear()".into(),
                    _ => format!("map[{loop_key}] = i"),
                };
                format!(
                    "{{\nvar i = 0\nfor (entry in map) {{\nSystem.write(entry)\n{change}\n\
                     i = i + 1\nif (i > 40) break\n}}\n}}\n"
                )
            }
            _ if self.below(10) == 0 => "map.clear()\n".into(),
            _ => format!("map = {{{key}: {value}, \"key\": map.count, {key}: 1}}\n"),
        }
    }

    fn constant_key(&mut self) -> &'static str {
        self.pick(&[
            "0",
            "-0",
            "1",
            "0.1",
            "-1.5",
            "1e300",
            "-1e-300",
            "1/0",
            "-1/0",
            "nan",
            "-nan",
            "4294967296",
            "9007199254740993",
            "null",
            "true",
            "false",
            "\"\"",
            "\"a\"",
            "\"key\"",
            "\"\\0\\u20ac\"",
            "1..2",
            "1...2",
            "0..61",
            "-0..61",
            "nan..1",
            "Num",
            "String",
            "Num.type",
            "Map",
        ])
    }

    /// A key that depends on the variable `i`.
    fn loop_key(&mut self) -> &'static str {
        self.pick(&[
            "i",
            "i",
            "i * 7",
            "i / 8",
            "-i",
            "i * 1e9",
            "1 / i",
            "\"%(i)\"",
            "\"key %(i * 3)\"",
            "i..5",
            "0...i",
            "-0...i",
        ])
    }

    fn block(&mut self, depth: usize) -> String {
        let mut block = String::from("{\n");
        for _ in 0..=self.below(3) {
            block += &self.statement(depth);
        }
        block + "}"
    }

    fn statement(&mut self, depth: usize) -> String {
        let simple = depth == 0;
        match self.below(if simple { 13 } else { 23 }) {
            0..=2 => format!("System.print({})\n", self.any(3)),
            3 => format!("{} = {}\n", self.pick(&["n", "m"]), self.number(2)),
            4 => {
                let (name, value) = (self.pick(&["s", "t"]), self.string(2));
                format!(
                    "{name} = {value}\nif ({name} is String && {name}.count > 99) {name} = \"a\"\n"
                )
            }
            5 => {
                let (name, value) = (self.pick(&["l", "k"]), self.list(2));
                format!("{name} = {value}\nif ({name} is List && {name}.count > 30) {name} = [1]\n")
            }
            6 => format!("x = {}\n", self.any(2)),
            7 => {
                let list = self.pick(&["l", "k"]);
                match self.below(9) {
                    0 => format!("{list}.add({})\n", self.element()),
                    1 => format!("{list}[{}] = {}\n", self.index(), self.element()),
                    2 => format!(
                        "System.print({list}.insert({}, {}))\n",
                        self.index(),
                        self.element()
                    ),
                    3 => format!("System.print({list}.removeAt({}))\n", self.index()),
                    4 => format!("System.print({list}.remove({}))\n", self.element()),
                    5 => format!("{list}.addAll([{}, {}])\n", self.element(), self.element()),
                    6 => format!("{list}.swap({}, {})\n", self.index(), self.index()),
                    7 => format!("{list}.sort {{|a, b| {} }}\n", self.boolean(1)),
                    _ => format!("{list}.clear()\n"),
                }
            }
            8 => format!("{}.size = {}\n", self.pick(&["p", "q"]), self.number(1)),
            9 => format!("f = {}\n", self.function(2)),
            10 => format!("p[{}] = {}\np = Shape.new(n)\n", self.any(1), self.any(1)),
            11 => format!(
                "d = {}\nif (d is Map && d.count > 30) d = {{}}\n",
                self.map(2)
            ),
            12 => match self.below(5) {
                0..=1 => format!("d[{}] = {}\n", self.key(), self.element()),
                2 => format!("System.print(d.remove({}))\n", self.key()),
                3 => format!("for (i in 0...{}) d[i] = i\n", self.below(30)),
                _ => "d.clear()\n".into(),
            },
            13..=14 => format!(
                "if ({}) {} else {}\n",
                self.condition(),
                self.block(depth - 1),
                self.block(depth - 1)
            ),
            15..=16 => {
                let sequence = self.short_sequence();
                let jump = self.pick(&["break", "continue"]);
                format!(
                    "for (i in {sequence}) {{\nif ({}) {jump}\nx = i\n{}}}\n",
                    self.condition(),
                    self.statement(depth - 1)
                )
            }
            17 => format!(
                "{{\nvar i = 0\nwhile (i < 4) {{\ni = i + 1\nvar j = i\nif ({}) {}\n\
                 f = Fn.new {{|y| j = j + i }}\n{}}}\n}}\n",
                self.condition(),
                self.pick(&["break", "continue"]),
                self.statement(depth - 1)
            ),
            18 => format!(
                "{{\nvar n = {}\nvar g = Fn.new {{\nn = n + 1\n{}return n\n}}\n\
                 System.print([g.call(), g.call(), n])\n}}\n",
                self.number(1),
                self.statement(depth - 1)
            ),
            19 => {
                let method = self.pick(&[
                    "made",
                    "apply(f, n)",
                    "apply(f, s)",
                    "apply(f, l)",
                    "missing",
                    "apply(f)",
                    "made",
                    "made",
                    "name",
                    "supertype",
                    "toString",
                ]);
                format!("System.print(Shape.{method})\n")
            }
            20 => {
                // C libraries differ in what a single number gives.
                let seed = format!("[{}, {}]", self.number(1), self.number(1));
                let seed = if BITS_ARE_THE_SAME { &seed } else { "[3, 4]" };
                self.pick(&["r = Random.new(SEED)\n", "r.shuffle(l)\n"])
                    .replace("SEED", seed)
            }
            21 => {
                // Fails if the code uses local variables.
                let code = self.statement(depth - 1).replace('\\', "\\\\");
                let code = code.replace('"', "\\\"").replace('%', "\\%");
                format!("Meta.eval(\"{code}\")\n")
            }
            _ => self.block(depth - 1) + "\n",
        }
    }

    fn condition(&mut self) -> String {
        if self.below(3) == 0 {
            self.any(1)
        } else {
            self.boolean(2)
        }
    }

    /// Something short to loop over.
    fn short_sequence(&mut self) -> String {
        match self.below(10) {
            0 => format!("{}..{}", self.below(5), self.below(5)),
            1 => format!("{}...{}", self.below(5), self.below(5)),
            2 => "l.toList".into(),
            3 => "s".into(),
            4 => "Countdown.new(3)".into(),
            5 => format!("l.toList.map {{|x| {} }}", self.any(1)),
            6 => format!("(1..6).where {{|x| {} }}", self.boolean(1)),
            7 => format!("(1..6).{}({})", self.pick(&["skip", "take"]), self.below(8)),
            8 => format!("d{}.toList", self.pick(&["", ".keys", ".values"])),
            _ => format!("t.{}", self.pick(&["bytes", "codePoints"])),
        }
    }

    fn index(&mut self) -> String {
        if self.below(6) == 0 {
            self.any(1)
        } else {
            self.pick(&["0", "1", "-1", "0", "1", "2", "-2", "3", "n"])
                .into()
        }
    }

    fn range(&mut self) -> String {
        let operator = self.pick(&["..", "..."]);
        format!("{}{operator}{}", self.index(), self.index())
    }

    /// Something that is a valid key most of the time.
    fn key(&mut self) -> String {
        match self.below(12) {
            0..=3 => self.pick(&["0", "1", "2", "\"a\"", "s", "n"]).into(),
            4..=6 => self.number(1),
            7..=8 => self.string(1),
            9 => format!("({})", self.range()),
            10 => self.pick(&["null", "true", "false", "Num", "Shape"]).into(),
            _ => self.any(1),
        }
    }

    fn map(&mut self, depth: usize) -> String {
        if self.below(60) == 0 {
            return self.pick(&["null", "n", "s", "l", "p"]).into();
        }
        if depth == 0 || self.below(4) == 0 {
            return self.pick(&["{}", "{1: 2}", "d", "d"]).into();
        }
        let mut map = String::from("{");
        for _ in 0..=self.below(4) {
            let (key, value) = (self.key(), self.any(depth - 1));
            write!(map, "{key}: {value}, ").unwrap();
        }
        map + "}"
    }

    fn any(&mut self, depth: usize) -> String {
        match self.below(14) {
            0..=2 => self.number(depth),
            3..=4 => self.string(depth),
            5 => self.boolean(depth),
            6 => self.list(depth),
            7 => format!("({})", self.range()),
            8 => self
                .pick(&["null", "x", "x", "p", "q", "Num", "Square"])
                .into(),
            9 => self.object(depth),
            10 => format!("{}.call({})", self.function(depth), self.number(1)),
            11 => {
                let map = self.map(depth.saturating_sub(1));
                match self.below(4) {
                    0 => format!("({map})"),
                    1 => format!("({map})[{}]", self.key()),
                    2 => format!("({map}).containsKey({})", self.key()),
                    _ => format!("({map}).count"),
                }
            }
            12 => {
                let method = self.pick(&[
                    "int()",
                    "float()",
                    "int(n)",
                    "float(m, 9)",
                    "sample(l)",
                    "sample(l, 2)",
                ]);
                format!("r.{method}")
            }
            _ => {
                let f = self.callee();
                match self.below(6) {
                    0 => "l[0]".into(),
                    1 => "l[-1]".into(),
                    2 => "k[1]".into(),
                    3 => format!("{f}.call(1)"),
                    4 => format!("{f}.call(s)"),
                    _ => "f.arity".into(),
                }
            }
        }
    }

    /// Something to put into a list. It is not a list, so that no list can contain
    /// itself, which could not be printed.
    fn element(&mut self) -> String {
        match self.below(4) {
            0..=1 => self
                .pick(&["1", "2.5", "null", "true", "p", "Num", "1..2"])
                .into(),
            2 => format!("({}).abs", self.number(1)),
            _ => format!("\"%({})\"", self.string(1)),
        }
    }

    fn function(&mut self, depth: usize) -> String {
        let depth = depth.saturating_sub(1);
        let outer = std::mem::replace(&mut self.in_function, true);
        let function = match self.below(4) {
            0 => format!("Fn.new {{|y| n = {} }}", self.number(depth)),
            1 => format!("Fn.new {{|y|\nx = y\nreturn {}\n}}", self.any(depth)),
            _ => format!("Fn.new {{|y| {} }}", self.any(depth)),
        };
        self.in_function = outer;
        function
    }

    /// A function that can be called from here.
    fn callee(&self) -> &'static str {
        if self.in_function {
            "Fn.new {|z| z }"
        } else {
            "f"
        }
    }

    fn object(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.pick(&["p.size", "q.size", "q", "p.name"]).into();
        }
        let next = depth - 1;
        match self.below(11) {
            0 => format!("p.scaled({}).size", self.number(next)),
            1 => format!("Shape.named({}, n).describe()", self.string(next)),
            2 => "q.describe()".into(),
            3 => format!("(p == {})", self.pick(&["p", "q", "n"])),
            4 => format!("(p + {}).size", self.pick(&["p", "q", "n"])),
            5 => format!("p[{}]", self.any(next)),
            6 => "(-p).size".into(),
            7 => format!("Shape.apply({}, {})", self.callee(), self.any(next)),
            8 => format!(
                "p.{}",
                self.pick(&["toString", "type", "missing", "size()"])
            ),
            9 => "[q.counter.call(), q.counter.call()]".into(),
            _ => format!(
                "Countdown.new(3).{}",
                self.pick(&["toList", "count", "isEmpty"])
            ),
        }
    }

    fn number(&mut self, depth: usize) -> String {
        if self.below(60) == 0 {
            return self.pick(&["null", "s", "l", "true", "p"]).into();
        }
        if depth == 0 || self.below(4) == 0 {
            return self
                .pick(&[
                    "0",
                    "1",
                    "2",
                    "3",
                    "7",
                    "-1",
                    "0.1",
                    "3.5",
                    "-0",
                    "255",
                    "1e300",
                    "1e-7",
                    "4294967295",
                    "4294967296",
                    "123456789012345",
                    "0x7f",
                    "n",
                    "n",
                    "m",
                    "m",
                    "(0/0)",
                    "(1/0)",
                    "Num.pi",
                    "Num.largest",
                    "Num.smallest",
                    "Num.maxSafeInteger",
                ])
                .into();
        }
        let next = depth - 1;
        match self.below(12) {
            0..=4 => {
                let operator =
                    self.pick(&["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "+", "*"]);
                let operator = if BITS_ARE_THE_SAME || !"&|^<<>>".contains(operator) {
                    operator
                } else {
                    "-"
                };
                let (left, right) = (self.number(next), self.number(next));
                format!("({left} {operator} {right})")
            }
            5 => {
                let operator = self.pick(&["-", "~"]);
                let operator = if BITS_ARE_THE_SAME { operator } else { "-" };
                format!("{operator}({})", self.number(next))
            }
            6..=7 => {
                let getter = self.pick(&[
                    "abs", "ceil", "floor", "round", "sign", "truncate", "fraction", "sqrt",
                ]);
                format!("({}).{getter}", self.number(next))
            }
            8 => {
                let method = self.pick(&["min", "max"]);
                format!("({}).{method}({})", self.number(next), self.number(next))
            }
            9 => {
                let (value, from, to) = (self.number(next), self.number(0), self.number(0));
                format!("({value}).clamp({from}, {to})")
            }
            10 => format!("({}).count", self.string(next)),
            _ => format!("({}).count", self.list(next)),
        }
    }

    fn string(&mut self, depth: usize) -> String {
        if self.below(60) == 0 {
            return self.pick(&["null", "n", "l", "true", "p"]).into();
        }
        if depth == 0 || self.below(4) == 0 {
            return self
                .pick(&[
                    "\"\"",
                    "\"a\"",
                    "\"ab\"",
                    "\" 12.5 \"",
                    "\"\u{e9}\\0x\"",
                    // No bytes that are never valid in UTF-8, because upstream
                    // replaces them by uninitialized memory when it copies a range.
                    "\"\\u20ac\"",
                    "\"a,b,,c\"",
                    "s",
                    "s",
                    "t",
                    "t",
                ])
                .into();
        }
        let next = depth - 1;
        match self.below(11) {
            0..=1 => format!("({} + {})", self.string(next), self.string(next)),
            2..=3 => {
                let parts = (self.any(next), self.any(next));
                format!("\"<%({}) and %({})>\"", parts.0, parts.1)
            }
            4 => format!("({}).toString", self.any(next)),
            5 => format!("({})[{}]", self.string(next), self.index()),
            6 => format!("({})[{}]", self.string(next), self.range()),
            7 => format!("({} * {})", self.string(next), self.below(4)),
            8 => {
                let (text, from) = (self.string(next), self.string(0));
                format!("({text}).replace({from}, {})", self.string(0))
            }
            9 => {
                let method = self.pick(&["trim", "trimStart", "trimEnd"]);
                format!("({}).{method}()", self.string(next))
            }
            _ => format!("({}).join({})", self.list(next), self.string(0)),
        }
    }

    fn boolean(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.pick(&["true", "false", "n > 1", "x == null"]).into();
        }
        let next = depth - 1;
        match self.below(9) {
            0..=1 => {
                let operator = self.pick(&["<", ">", "<=", ">="]);
                format!("({} {operator} {})", self.number(next), self.number(next))
            }
            2..=3 => {
                let operator = self.pick(&["==", "!="]);
                format!("({} {operator} {})", self.any(next), self.any(next))
            }
            4 => format!("!({})", self.any(next)),
            5 => {
                let operator = self.pick(&["&&", "||"]);
                format!("({} {operator} {})", self.any(next), self.any(next))
            }
            6 => {
                let class = self.pick(&["Num", "String", "List", "Shape", "Object", "Sequence"]);
                format!("(({}) is {class})", self.any(next))
            }
            7 => {
                let method = self.pick(&["contains", "startsWith", "endsWith"]);
                format!("({}).{method}({})", self.string(next), self.string(0))
            }
            _ => {
                let getter = self.pick(&["isInteger", "isNan", "isInfinity"]);
                format!("({}).{getter}", self.number(next))
            }
        }
    }

    fn list(&mut self, depth: usize) -> String {
        if self.below(60) == 0 {
            return self.pick(&["null", "n", "s", "true", "p"]).into();
        }
        if depth == 0 || self.below(4) == 0 {
            return self
                .pick(&["[]", "[1]", "l", "k", "[3, 1, 2]", "[null, \"b\", 1..2]"])
                .into();
        }
        let next = depth - 1;
        match self.below(11) {
            0..=1 => {
                let mut list = String::from("[");
                for _ in 0..=self.below(4) {
                    write!(list, "{}, ", self.any(next)).unwrap();
                }
                list + "]"
            }
            2 => format!("({} + {})", self.list(next), self.list(next)),
            3 => format!("({} * {})", self.list(next), self.below(4)),
            4 => format!("({})[{}]", self.list(next), self.range()),
            5 => format!("List.filled({}, {})", self.below(6), self.any(next)),
            6 => format!("({}).toList", self.short_sequence()),
            7 => format!("({}).split({})", self.string(next), self.string(0)),
            8 => format!("[3, n, m, 1].sort {{|a, b| {} }}", self.boolean(1)),
            9 => format!(
                "[({}).reduce {{|a, b| {} }}]",
                self.short_sequence(),
                self.any(next)
            ),
            _ => {
                let method = self.pick(&["any", "all", "count"]);
                let sequence = self.short_sequence();
                format!("[({sequence}).{method} {{|y| {} }}]", self.any(next))
            }
        }
    }
}
