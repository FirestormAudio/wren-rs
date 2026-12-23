//! The command line of `wren`.

use std::str::FromStr;

/// What `wren --help` prints.
pub const USAGE: &str = "\
Usage: wren [options] [script.wren]

Runs a script, or starts an interactive session if there is none.

Options:
  --vm <c|rust>      The VM that runs it: the one in C, which is the default, or the
                     one in Rust.
  --inspect[=PORT]   Wait for a debugger on this port of localhost (default 4711)
                     before running the script.
  --help             Show this help.
";

/// Which VM runs the script.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VmKind {
    /// The VM in C, of the crate `wren-core`.
    #[default]
    C,
    /// The VM in Rust, of the crate `wren-vm`.
    Rust,
}

impl FromStr for VmKind {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        match name {
            "c" => Ok(Self::C),
            "rust" => Ok(Self::Rust),
            _ => Err(format!("unknown VM '{name}', expected 'c' or 'rust'")),
        }
    }
}

#[cfg(feature = "inspect")]
impl From<VmKind> for wren_dap::VmKind {
    fn from(kind: VmKind) -> Self {
        match kind {
            VmKind::C => Self::C,
            VmKind::Rust => Self::Rust,
        }
    }
}

/// The arguments of `wren`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The VM to use.
    pub vm: VmKind,
    /// The file to run.
    pub script: Option<String>,
    /// The port on which to wait for a debugger.
    pub inspect: Option<u16>,
    /// Whether to only show the help.
    pub help: bool,
}

impl Options {
    /// Parse the arguments, of which the first one is the program itself.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.iter().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--vm" {
                let name = args.next().ok_or("--vm requires a value")?;
                options.vm = name.parse()?;
            } else if let Some(name) = arg.strip_prefix("--vm=") {
                options.vm = name.parse()?;
            } else if arg == "--help" {
                options.help = true;
            } else if arg == "--inspect" {
                options.inspect = Some(4711);
            } else if let Some(port) = arg.strip_prefix("--inspect=") {
                let port = port.parse().map_err(|_| format!("invalid port '{port}'"))?;
                options.inspect = Some(port);
            } else if arg.starts_with("--") {
                return Err(format!("unknown option '{arg}'"));
            } else if options.script.is_none() {
                options.script = Some(arg.clone());
            }
        }
        if options.inspect.is_some() && cfg!(not(feature = "inspect")) {
            return Err("this program was built without --inspect".to_string());
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::{Options, VmKind};

    fn parse(args: &[&str]) -> Result<(VmKind, Option<String>), String> {
        let args: Vec<_> = ["wren"]
            .iter()
            .chain(args)
            .map(ToString::to_string)
            .collect();
        Options::parse(&args).map(|options| (options.vm, options.script))
    }

    #[test]
    fn options_and_the_script_can_be_in_any_order() {
        let script = || Some("a.wren".to_string());
        assert_eq!(parse(&[]), Ok((VmKind::C, None)));
        assert_eq!(parse(&["a.wren", "x"]), Ok((VmKind::C, script())));
        assert_eq!(parse(&["--vm", "rust"]), Ok((VmKind::Rust, None)));
        assert_eq!(parse(&["--vm", "c", "a.wren"]), Ok((VmKind::C, script())));
        assert_eq!(
            parse(&["--vm=rust", "a.wren"]),
            Ok((VmKind::Rust, script()))
        );
        assert_eq!(
            parse(&["a.wren", "--vm", "rust"]),
            Ok((VmKind::Rust, script()))
        );
    }

    #[test]
    fn wrong_options_are_errors() {
        for args in [
            &["--vm"][..],
            &["--vm", "java"],
            &["--vm="],
            &["--fast"],
            &["--inspect=70000"],
            &["--inspect="],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[cfg(feature = "inspect")]
    #[test]
    fn inspect_has_a_default_port() {
        for (arg, port) in [("--inspect", 4711), ("--inspect=5005", 5005)] {
            let args = ["wren", arg, "a.wren"].map(String::from);
            assert_eq!(Options::parse(&args).unwrap().inspect, Some(port));
        }
    }
}
