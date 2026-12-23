//! How modules in files are named, and what the names in imports refer to.
//!
//! A module is named by the path of its file without the `.wren` extension. The
//! name starts with `/`, `./`, `../` or a drive like `C:/`, and always uses `/`
//! as the separator. The same file always gets the same name, so that a module
//! is only loaded once.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Modules that are part of the VM instead of being loaded from files.
pub const BUILT_IN: [&str; 2] = ["meta", "random"];

/// The name of the module in the file at `path`.
pub fn module_name(path: &str) -> String {
    let path = path.replace('\\', "/");
    normalize(path.strip_suffix(".wren").unwrap_or(&path))
}

/// The path of the file that contains `module`.
pub fn module_file(module: &str) -> String {
    format!("{module}.wren")
}

/// The name of the module that `import "name"` in the module `importer` refers
/// to.
///
/// Names that start with `./` or `../` are relative to the importing module.
/// Other names are relative to `program`, the module that was started, unless
/// they are absolute paths or [built in](BUILT_IN).
pub fn resolve_import(program: &str, importer: &str, name: &str) -> String {
    if BUILT_IN.contains(&name) {
        return name.to_string();
    }
    let name = name.replace('\\', "/");
    if name.starts_with('/') || has_drive(&name) {
        return normalize(&name);
    }
    let base = if is_relative(&name) {
        importer
    } else {
        program
    };
    let directory = base.rfind('/').map_or("", |end| &base[..=end]);
    normalize(&format!("{directory}{name}"))
}

/// Whether an import is relative to the module that contains it.
pub fn is_relative(name: &str) -> bool {
    name.starts_with("./") || name.starts_with("../")
}

/// Whether what an import refers to depends on which program is running.
pub fn depends_on_program(name: &str) -> bool {
    let name = name.replace('\\', "/");
    !BUILT_IN.contains(&name.as_str())
        && !is_relative(&name)
        && !name.starts_with('/')
        && !has_drive(&name)
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// Bring a path that uses `/` into the form that all module names have.
fn normalize(path: &str) -> String {
    let (root, rest) = if has_drive(path) {
        // Windows ignores the case of the drive letter, and programs differ.
        (path[..2].to_ascii_uppercase() + "/", &path[2..])
    } else if path.starts_with('/') {
        (String::from("/"), path)
    } else {
        (String::new(), path)
    };

    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            // There is nothing above the root.
            ".." if !root.is_empty() => {}
            _ => parts.push(part),
        }
    }

    let path = parts.join("/");
    if root.is_empty() && parts.first() != Some(&"..") {
        format!("./{path}")
    } else {
        root + &path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_files() {
        for (path, name) in [
            ("a.wren", "./a"),
            ("./a.wren", "./a"),
            ("dir//b/../a.wren", "./dir/a"),
            ("a/../../b.wren", "../b"),
            ("../../a.wren", "../../a"),
            ("/x/./a.wren", "/x/a"),
            ("/../a.wren", "/a"),
            ("dir\\a.wren", "./dir/a"),
            ("c:\\x\\a.wren", "C:/x/a"),
            ("C:/../a.wren", "C:/a"),
            ("script", "./script"),
        ] {
            assert_eq!(module_name(path), name, "{path}");
        }
    }

    #[test]
    fn imports() {
        let resolve = |importer, name| resolve_import("./app/main", importer, name);
        // Relative to the importer.
        assert_eq!(resolve("./app/lib/x", "./y"), "./app/lib/y");
        assert_eq!(resolve("./app/lib/x", "../y"), "./app/y");
        assert_eq!(resolve("./app/lib/x", "../../../y"), "../y");
        // Relative to the program.
        assert_eq!(resolve("./app/lib/x", "y"), "./app/y");
        assert_eq!(resolve("./app/lib/x", "lib/../y"), "./app/y");
        // Neither.
        assert_eq!(resolve("./app/lib/x", "/y"), "/y");
        assert_eq!(resolve("./app/lib/x", "d:/y"), "D:/y");
        assert_eq!(resolve("./app/lib/x", "random"), "random");
        assert_eq!(resolve("./app/lib/x", "./random"), "./app/lib/random");
        // Programs in the root directory, and names that are not paths.
        assert_eq!(resolve_import("/main", "/main", "./y"), "/y");
        assert_eq!(resolve_import("repl", "repl", "y"), "./y");
    }
}
