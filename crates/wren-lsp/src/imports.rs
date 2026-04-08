//! Cross-file import resolution.
//!
//! Resolves `import "module"` statements to actual `.wren` file paths
//! by searching relative to the importing file and workspace roots.

use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::Url;

/// Resolve a Wren module name to a file path.
///
/// Wren modules are resolved by:
/// 1. Relative to the importing file: `./module.wren`
/// 2. Relative to workspace roots: `<root>/module.wren`
///
/// Returns `None` if the module cannot be found.
pub fn resolve_module(
    module_name: &str,
    importing_file: &Url,
    workspace_roots: &[Url],
) -> Option<Url> {
    let importing_path = importing_file.to_file_path().ok()?;
    let importing_dir = importing_path.parent()?;

    // Try relative to importing file
    let candidate = importing_dir.join(format!("{module_name}.wren"));
    if candidate.is_file() {
        return Url::from_file_path(candidate).ok();
    }

    // Try with nested path (e.g., "foo/bar" -> "foo/bar.wren")
    let nested = importing_dir.join(module_name).with_extension("wren");
    if nested.is_file() {
        return Url::from_file_path(nested).ok();
    }

    // Try relative to workspace roots
    for root in workspace_roots {
        if let Ok(root_path) = root.to_file_path() {
            let candidate = root_path.join(format!("{module_name}.wren"));
            if candidate.is_file() {
                return Url::from_file_path(candidate).ok();
            }
            let nested = root_path.join(module_name).with_extension("wren");
            if nested.is_file() {
                return Url::from_file_path(nested).ok();
            }
        }
    }

    None
}

/// Find all `.wren` files under a directory (non-recursive for now).
#[allow(dead_code)]
pub fn find_wren_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "wren") && path.is_file() {
                files.push(path);
            }
        }
    }
    files
}
