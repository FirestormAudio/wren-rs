//! Signature help provider — shows parameter info when writing method calls.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};

/// Provide signature help at `offset` in the source.
///
/// We look for the nearest method/constructor definition whose name matches
/// a call being made. This is heuristic — a full type-aware analysis would
/// need type inference.
pub fn signature_help(index: &SymbolIndex, _offset: usize) -> Option<SignatureHelp> {
    // Collect all callable definitions (methods, constructors)
    let sigs: Vec<SignatureInformation> = index
        .definitions
        .iter()
        .filter(|d| {
            matches!(
                d.kind,
                SymKind::Method | SymKind::StaticMethod | SymKind::Constructor | SymKind::Setter
            ) && !d.params.is_empty()
        })
        .map(|def| {
            let label = def.detail.clone().unwrap_or_else(|| def.name.clone());

            let params: Vec<ParameterInformation> = def
                .params
                .iter()
                .map(|p| ParameterInformation {
                    label: ParameterLabel::Simple(p.clone()),
                    documentation: None,
                })
                .collect();

            let mut container_prefix = String::new();
            if let Some(c) = &def.container {
                container_prefix = format!("{c}.");
            }

            SignatureInformation {
                label: format!("{container_prefix}{label}"),
                documentation: None,
                parameters: Some(params),
                active_parameter: None,
            }
        })
        .collect();

    if sigs.is_empty() {
        return None;
    }

    Some(SignatureHelp {
        signatures: sigs,
        active_signature: Some(0),
        active_parameter: None,
    })
}
