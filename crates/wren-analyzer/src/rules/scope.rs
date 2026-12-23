//! Pass 1: redeclared and unused variables.

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::Severity;

use crate::index::{SymKind, SymbolIndex};
use crate::{AnalyzerDiagnostic, RelatedInfo};

pub(crate) fn check(index: &SymbolIndex) -> Vec<AnalyzerDiagnostic> {
    let redeclared = index.redeclared.iter().map(|&(id, previous)| {
        let def = &index.definitions[id];
        AnalyzerDiagnostic {
            message: format!("Variable '{}' is already declared in this scope", def.name),
            span: def.name_span,
            severity: Severity::Error,
            related: Some(RelatedInfo {
                message: "Previously declared here".to_string(),
                span: index.definitions[previous].name_span,
            }),
        }
    });

    let mut used = alloc::vec![false; index.definitions.len()];
    for id in index.references.iter().filter_map(|r| r.definition) {
        used[id] = true;
    }
    let unused = index
        .definitions
        .iter()
        .zip(used)
        .filter_map(|(def, used)| {
            if used || def.name.starts_with('_') {
                return None;
            }
            let (kind, severity) = match def.kind {
                SymKind::ModuleVariable => ("Module variable", Severity::Warning),
                SymKind::ImportedSymbol => ("Import", Severity::Warning),
                SymKind::LocalVariable => ("Local variable", Severity::Warning),
                SymKind::LoopVariable => ("Loop variable", Severity::Warning),
                SymKind::Parameter => ("Parameter", Severity::Hint),
                _ => return None,
            };
            Some(AnalyzerDiagnostic {
                message: format!("{kind} '{}' is never used", def.name),
                span: def.name_span,
                severity,
                related: None,
            })
        });

    redeclared.chain(unused).collect()
}
