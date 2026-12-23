//! Find references provider.

use tower_lsp::lsp_types::*;

use crate::program::Program;

/// Find all references to the symbol at `offset`.
pub fn find_references(
    program: &Program,
    offset: usize,
    include_declaration: bool,
) -> Vec<Location> {
    let places = program.places_at(offset).into_iter();
    places
        .filter(|place| include_declaration || place.ref_kind.is_some())
        .map(|place| program.location(place))
        .collect()
}
