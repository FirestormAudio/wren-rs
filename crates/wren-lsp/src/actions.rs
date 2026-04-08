//! Code actions provider.
//!
//! Provides quick-fix code actions:
//! - Remove unused variable
//! - Sort imports (future)

use std::collections::HashMap;

use tower_lsp::lsp_types::*;
use wren_analyzer::AnalyzerDiagnostic;

/// Generate code actions for the given diagnostics in the requested range.
pub fn code_actions(
    uri: &Url,
    diagnostics: &[AnalyzerDiagnostic],
    source: &str,
    range: Range,
) -> Vec<CodeActionOrCommand> {
    let mut actions = Vec::new();

    for diag in diagnostics {
        let diag_range = crate::symbols::span_to_range(diag.span, source);

        // Check if the diagnostic overlaps with the requested range
        if !ranges_overlap(diag_range, range) {
            continue;
        }

        // "Remove unused variable" for unused module-level vars
        if diag.message.contains("is never used") {
            if let Some(action) = remove_unused_var_action(uri, diag, source) {
                actions.push(CodeActionOrCommand::CodeAction(action));
            }
        }

        // "Prefix with _" for unused variables
        if diag.message.contains("is never used") {
            if let Some(action) = prefix_underscore_action(uri, diag, source) {
                actions.push(CodeActionOrCommand::CodeAction(action));
            }
        }
    }

    actions
}

fn remove_unused_var_action(
    uri: &Url,
    diag: &AnalyzerDiagnostic,
    source: &str,
) -> Option<CodeAction> {
    // Find the full line containing the diagnostic to remove it
    let start = diag.span.start;
    // Walk back to line start
    let line_start = source[..start].rfind('\n').map_or(0, |p| p + 1);
    // Walk forward to line end
    let line_end = source[start..]
        .find('\n')
        .map_or(source.len(), |p| start + p + 1);

    let remove_span = wren_syntax::span::Span::new(line_start, line_end);
    let range = crate::symbols::span_to_range(remove_span, source);

    let edit = TextEdit {
        range,
        new_text: String::new(),
    };

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), vec![edit]);

    let lsp_diag = Diagnostic {
        range: crate::symbols::span_to_range(diag.span, source),
        severity: Some(DiagnosticSeverity::WARNING),
        message: diag.message.clone(),
        source: Some("wren".to_string()),
        ..Default::default()
    };

    Some(CodeAction {
        title: "Remove unused variable".to_string(),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![lsp_diag]),
        edit: Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }),
        is_preferred: Some(false),
        ..Default::default()
    })
}

fn prefix_underscore_action(
    uri: &Url,
    diag: &AnalyzerDiagnostic,
    source: &str,
) -> Option<CodeAction> {
    // Extract the variable name from the message
    let name = diag
        .message
        .strip_prefix("Module variable '")?
        .split('\'')
        .next()?;

    if name.starts_with('_') {
        return None; // already prefixed
    }

    let range = crate::symbols::span_to_range(diag.span, source);
    let new_name = format!("_{name}");

    let edit = TextEdit {
        range,
        new_text: new_name.clone(),
    };

    let mut changes = HashMap::new();
    changes.insert(uri.clone(), vec![edit]);

    let lsp_diag = Diagnostic {
        range,
        severity: Some(DiagnosticSeverity::WARNING),
        message: diag.message.clone(),
        source: Some("wren".to_string()),
        ..Default::default()
    };

    Some(CodeAction {
        title: format!("Rename to '{new_name}'"),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![lsp_diag]),
        edit: Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }),
        is_preferred: Some(true),
        ..Default::default()
    })
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    !(a.end.line < b.start.line
        || (a.end.line == b.start.line && a.end.character < b.start.character)
        || b.end.line < a.start.line
        || (b.end.line == a.start.line && b.end.character < a.start.character))
}
