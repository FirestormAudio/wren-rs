//! Interactive REPL for Wren.
//!
//! Features:
//! - Readline editing and persistent history via `rustyline`
//! - Multi-line input: accumulates until all `{`/`(`/`[` are closed
//! - Persistent module state: all lines share the `repl` module
//! - Expression auto-print: non-statement expressions print their result
//! - Special commands: `:help`, `:quit`/`:q`, `:load <file>`, `:reset`

use std::fs;
use std::io::Write;
use std::path::Path;

use rustyline::error::ReadlineError;
use rustyline::history::FileHistory;
use rustyline::{Config, Editor};

use wren_core::vm::CWrenVm;
use wren_core::WrenError;

use crate::diagnostics;

// ─── Prelude ──────────────────────────────────────────────────────────────────

/// Wren code loaded into the `repl` module before the interactive loop.
const REPL_PRELUDE: &str = r#"
// Internal: print return values with a dimmed "=> " prefix.
// Strings are shown quoted to distinguish them from printed output.
class ReplPrint {
  static eval(value) {
    if (value == null) return
    var prefix = "\x1b[2m=> \x1b[0m"
    if (value is String) {
      System.print(prefix + "\"" + value + "\"")
    } else {
      System.print(prefix + value.toString)
    }
  }
}

// InspectHelper — pretty-prints a value with its runtime type.
class InspectHelper {
  static run(value) {
    if (value == null) {
      System.print("(null)")
    } else if (value is Bool) {
      System.print("(Bool) %(value)")
    } else if (value is Num) {
      System.print("(Num) %(value)")
    } else if (value is String) {
      System.print("(String) \"%(value)\"")
    } else if (value is List) {
      System.print("(List[%(value.count)]) %(value)")
    } else if (value is Map) {
      System.print("(Map{%(value.count)}) %(value)")
    } else if (value is Range) {
      System.print("(Range) %(value)")
    } else if (value is Fiber) {
      System.print("(Fiber) done=%(value.isDone)")
    } else if (value is Class) {
      System.print("(Class) %(value)")
    } else if (value is Fn) {
      System.print("(Fn)")
    } else {
      System.print("(%(value.type.name)) %(value)")
    }
  }
}

var inspect = Fn.new { |value| InspectHelper.run(value) }

var help = Fn.new {
  System.print("=== Wren REPL ===")
  System.print("")
  System.print("Special commands (prefix with ':'):")
  System.print("  :help           - this message")
  System.print("  :quit / :q      - exit")
  System.print("  :load <file>    - load and run a .wren file")
  System.print("  :reset          - (note: VM state cannot be fully reset)")
  System.print("")
  System.print("Built-in types:")
  System.print("  Num  String  Bool  List  Map  Fiber  Fn  Range  Class  Null")
  System.print("")
  System.print("REPL helpers:")
  System.print("  inspect.call(v)  - print type tag and value")
  System.print("  help.call()      - this screen")
  System.print("")
  System.print("Tips:")
  System.print("  * Expression results auto-print (e.g. just type '1 + 2')")
  System.print("  * Multi-line: open '{' or '(' and keep typing until closed")
  System.print("  * Up/Down arrows navigate history")
  System.print("  * Ctrl-C clears current line; Ctrl-D exits")
}
"#;

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Statement keywords that should not be auto-wrapped for printing.
const STATEMENT_PREFIXES: &[&str] = &[
    "var ",
    "class ",
    "import ",
    "for ",
    "while ",
    "if ",
    "return ",
    "break ",
    "continue ",
    "//",
    "/*",
];

/// Returns `true` when `input` looks like a declaration or control-flow
/// statement (and therefore should not be auto-printed).
fn is_statement(input: &str) -> bool {
    let t = input.trim_start();
    // Opening block or empty
    if t.starts_with('{') || t.is_empty() {
        return true;
    }
    STATEMENT_PREFIXES.iter().any(|p| t.starts_with(p))
}

/// Count net open-brace/paren/bracket depth, ignoring characters inside
/// string literals (handles `\"` escape and basic `%(...)` interpolation).
fn net_depth(s: &str) -> i32 {
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_string => {
                chars.next(); // skip escaped character
            }
            '"' => in_string = !in_string,
            '{' | '(' | '[' if !in_string => depth += 1,
            '}' | ')' | ']' if !in_string => depth -= 1,
            _ => {}
        }
    }
    depth
}

// ─── REPL ─────────────────────────────────────────────────────────────────────

pub struct Repl {
    vm: CWrenVm,
    editor: Editor<(), FileHistory>,
    history_path: Option<std::path::PathBuf>,
}

impl Repl {
    pub fn new() -> Self {
        // VM with stdout output and filesystem module loading.
        let vm = CWrenVm::with_modules(
            |text| {
                print!("{text}");
                let _ = std::io::stdout().flush();
            },
            |importer: &str, name: &str| {
                if name.starts_with("./") || name.starts_with("../") {
                    let base = Path::new(importer)
                        .parent()
                        .and_then(|p| p.to_str())
                        .unwrap_or(".");
                    Some(format!("{base}/{name}"))
                } else {
                    Some(name.to_string())
                }
            },
            |module_name: &str| fs::read_to_string(format!("{module_name}.wren")).ok(),
        );

        let config = Config::builder()
            .history_ignore_dups(true)
            .expect("history_ignore_dups")
            .max_history_size(2000)
            .expect("max_history_size")
            .build();

        let editor: Editor<(), FileHistory> = Editor::with_config(config).expect("Editor::new");

        // Persist history to ~/.wren_history (fall back to .wren_history in cwd).
        let history_path = std::env::var("HOME")
            .ok()
            .map(|h| Path::new(&h).join(".wren_history"))
            .or_else(|| Some(Path::new(".wren_history").to_path_buf()));

        Self {
            vm,
            editor,
            history_path,
        }
    }

    // ─── Internal helpers ─────────────────────────────────────────────────────

    fn load_history(&mut self) {
        if let Some(path) = &self.history_path.clone() {
            let _ = self.editor.load_history(path);
        }
    }

    fn save_history(&mut self) {
        if let Some(path) = &self.history_path.clone() {
            let _ = self.editor.save_history(path);
        }
    }

    fn load_prelude(&mut self) -> bool {
        match self.vm.interpret("repl", REPL_PRELUDE) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("Failed to load REPL prelude: {e:?}");
                false
            }
        }
    }

    /// Handle a `:command` line. Returns `true` if the loop should exit.
    fn handle_command(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        let (cmd, rest) = trimmed
            .split_once(' ')
            .map_or((trimmed, ""), |(a, b)| (a, b.trim()));

        match cmd {
            ":quit" | ":q" | ":exit" => {
                return true;
            }
            ":help" => {
                let _ = self.vm.interpret("repl", "help.call()");
            }
            ":reset" => {
                eprintln!(
                    "Note: the Wren VM module state cannot be reset without restarting. \
                     Start a new session for a clean slate."
                );
            }
            ":load" => {
                if rest.is_empty() {
                    eprintln!("Usage: :load <file.wren>");
                } else {
                    self.load_file(rest);
                }
            }
            _ => {
                eprintln!("Unknown command `{cmd}`. Try :help");
            }
        }
        false
    }

    fn load_file(&mut self, filename: &str) {
        match fs::read_to_string(filename) {
            Ok(source) => {
                let module = filename.strip_suffix(".wren").unwrap_or(filename);
                match self.vm.interpret(module, &source) {
                    Ok(()) => eprintln!("Loaded {filename}."),
                    Err(e) => self.print_error(e),
                }
            }
            Err(e) => eprintln!("Cannot read `{filename}`: {e}"),
        }
    }

    /// Evaluate a complete (balanced) input string.
    fn eval(&mut self, input: &str) {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return;
        }

        // For expressions, try auto-print via _REPLPrint.eval(expr).
        // If the expression contains commas at the top level (multiple args),
        // or fails to compile as an expression, fall back to direct interpret.
        if !is_statement(trimmed) {
            let wrapped = format!("ReplPrint.eval({trimmed})");
            match self.vm.interpret("repl", &wrapped) {
                Ok(()) => return,
                // Compile error means it wasn't a valid single expression —
                // fall through to direct interpret below.
                Err(WrenError::Compile(_)) => {}
                Err(e) => {
                    self.print_error(e);
                    return;
                }
            }
        }

        match self.vm.interpret("repl", trimmed) {
            Ok(()) => {}
            Err(e) => self.print_error(e),
        }
    }

    fn print_error(&self, error: WrenError) {
        match error {
            WrenError::Compile(error) => {
                let src = &error.source;
                // For single-line REPL input, show a compact inline error.
                // For multi-line (file loads) use the rich ariadne renderer.
                if src.lines().count() <= 3 {
                    for diag in &error.diagnostics {
                        let byte = diag.span.start.min(src.len());
                        let col = src[..byte].chars().rev().take_while(|&c| c != '\n').count() + 1;
                        eprintln!(
                            "  \x1b[1;31mCompile error\x1b[0m (col {col}): {}",
                            diag.message
                        );
                        // Underline the offending column
                        let line_text = src.lines().last().unwrap_or("");
                        eprintln!("  {line_text}");
                        eprintln!("  {}\x1b[31m^\x1b[0m", " ".repeat(col.saturating_sub(1)));
                    }
                } else {
                    diagnostics::render_compile_error(&error);
                }
            }
            WrenError::Runtime(mut error) => {
                for error in std::mem::take(&mut error.compile_errors) {
                    diagnostics::render_compile_error(&error);
                }
                eprintln!("  \x1b[1;31mRuntime error\x1b[0m: {}", error.message);
            }
            e => {
                eprintln!("  \x1b[1;31mError\x1b[0m: {e}");
            }
        }
        // Ensure prompt appears on a fresh line
        let _ = std::io::stderr().flush();
        // Re-print the source reference for context
        let _ = std::io::stdout().flush();
    }

    // ─── Main loop ────────────────────────────────────────────────────────────

    pub fn run(&mut self) {
        eprintln!("Wren REPL  (type :help for help, :quit to exit, Ctrl-D to quit)");
        eprintln!();

        self.load_history();

        if !self.load_prelude() {
            return;
        }

        // Multi-line accumulation buffer and open-bracket depth counter.
        let mut buffer = String::new();
        let mut depth: i32 = 0;

        loop {
            let prompt = if depth > 0 { "... " } else { ">>> " };

            match self.editor.readline(prompt) {
                Ok(line) => {
                    // Special commands only at the top level (not mid-block).
                    if depth == 0 {
                        let t = line.trim();
                        if t.starts_with(':') {
                            self.editor.add_history_entry(t).ok();
                            self.save_history();
                            if self.handle_command(t) {
                                break;
                            }
                            continue;
                        }
                    }

                    // Blank line while in continuation mode → force-submit
                    // (escape hatch for stuck unclosed strings / typos).
                    if line.trim().is_empty() && depth > 0 {
                        let input = std::mem::take(&mut buffer);
                        depth = 0;
                        let input = input.trim();
                        if !input.is_empty() {
                            let history_entry = input.lines().next().unwrap_or(input);
                            self.editor.add_history_entry(history_entry).ok();
                            self.save_history();
                            self.eval(input);
                        }
                        continue;
                    }

                    // Append to accumulation buffer.
                    if !buffer.is_empty() {
                        buffer.push('\n');
                    }
                    buffer.push_str(&line);

                    // Re-compute depth from the full buffer so that string
                    // state carries correctly across lines.
                    depth = net_depth(&buffer);

                    // Once all brackets are closed, evaluate.
                    if depth <= 0 {
                        depth = 0;
                        let input = std::mem::take(&mut buffer);
                        let input = input.trim();
                        if !input.is_empty() {
                            // Store in history (use first line for brevity if multi-line).
                            let history_entry = input.lines().next().unwrap_or(input);
                            self.editor.add_history_entry(history_entry).ok();
                            self.save_history();
                            self.eval(input);
                        }
                    }
                }

                // Ctrl-C: cancel current buffer without exiting.
                Err(ReadlineError::Interrupted) => {
                    if !buffer.is_empty() {
                        buffer.clear();
                        depth = 0;
                        eprintln!("^C");
                    } else {
                        eprintln!("^C  (use :quit or Ctrl-D to exit)");
                    }
                }

                // Ctrl-D / EOF: exit cleanly.
                Err(ReadlineError::Eof) => {
                    eprintln!("\nBye!");
                    break;
                }

                Err(e) => {
                    eprintln!("Readline error: {e:?}");
                    break;
                }
            }
        }

        self.save_history();
    }
}
