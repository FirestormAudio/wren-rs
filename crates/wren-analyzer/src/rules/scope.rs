//! Pass 1: redeclared and unused variables.

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use wren_syntax::ast::Severity;

use crate::index::{SymKind, SymbolIndex};
use crate::{AnalyzerDiagnostic, RelatedInfo, CORE_CLASSES};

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

    let built_in = index.definitions.iter().filter(|def| {
        // Importing one of them under its name is just as invalid.
        def.is_module_level && CORE_CLASSES.contains(&def.name.as_str())
    });
    let built_in = built_in.map(|def| AnalyzerDiagnostic {
        message: format!(
            "Variable '{}' is already defined as a built-in class",
            def.name
        ),
        span: def.name_span,
        severity: Severity::Error,
        related: None,
    });

    redeclared
        .chain(built_in)
        .chain(used_too_early(index))
        .chain(unused)
        .collect()
}

/// Uses of module variables before their definition. This is allowed if the name
/// starts with a capital letter.
fn used_too_early(index: &SymbolIndex) -> impl Iterator<Item = AnalyzerDiagnostic> + '_ {
    index.references.iter().filter_map(|reference| {
        let id = reference.definition?;
        let def = &index.definitions[id];
        let is_checked = def.is_module_level
            && reference.member.is_none()
            // The reference can be to the first of these.
            && index.redeclared.iter().all(|(redeclared, _)| *redeclared != id)
            && def.name.starts_with(|c: char| c.is_ascii_lowercase());
        // A variable is defined after its value was computed.
        let start = match def.kind {
            SymKind::ModuleVariable => def.full_span.end,
            _ => def.name_span.start,
        };
        (is_checked && reference.span.start < start).then(|| AnalyzerDiagnostic {
            message: format!("Variable '{}' is used before its definition", def.name),
            span: reference.span,
            severity: Severity::Error,
            related: Some(RelatedInfo {
                message: "Defined here".to_string(),
                span: def.name_span,
            }),
        })
    })
}
