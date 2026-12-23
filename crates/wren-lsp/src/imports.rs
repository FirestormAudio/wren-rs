//! Cross-file import resolution.

use std::path::Path;

use tower_lsp::lsp_types::Url;
use wren_syntax::modules;

/// The file that `import "name"` in `importing_file` refers to, if it exists.
///
/// Names that are not relative depend on which program is running, which is not
/// known here. They are looked up next to the importing file, as if it were the
/// program, and then in the workspace roots.
pub fn resolve_module(name: &str, importing_file: &Url, workspace_roots: &[Url]) -> Option<Url> {
    let importer = importing_file.to_file_path().ok()?;
    let importer = modules::module_name(importer.to_str()?);

    let programs = workspace_roots.iter().filter_map(|root| {
        let main = root.to_file_path().ok()?.join("main");
        Some(modules::module_name(main.to_str()?))
    });
    std::iter::once(importer.clone())
        .chain(programs)
        .map(|program| modules::resolve_import(&program, &importer, name))
        .map(|module| modules::module_file(&module))
        .find(|file| Path::new(file).is_file())
        .and_then(|file| Url::from_file_path(file).ok())
}
