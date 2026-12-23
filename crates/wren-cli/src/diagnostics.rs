//! Rich error rendering using ariadne.
//!
//! Converts Wren's structured diagnostic data into beautifully formatted
//! error output with source context, underlines, and colors.

use ariadne::{Color, ColorGenerator, Label, Report, ReportKind, Source};
use wren_core::CompileError;
use wren_syntax::ast::Severity;

/// Render compile errors with source context to stderr.
pub fn render_compile_error(error: &CompileError) {
    let (source, module) = (error.source.as_str(), error.module.as_str());
    let mut colors = ColorGenerator::new();
    let src = Source::from(source);

    for diag in &error.diagnostics {
        let kind = match diag.severity {
            Severity::Error => ReportKind::Error,
            Severity::Warning => ReportKind::Warning,
            Severity::Info | Severity::Hint => ReportKind::Advice,
        };

        let primary_color = match diag.severity {
            Severity::Error => Color::Red,
            Severity::Warning => Color::Yellow,
            _ => Color::Blue,
        };

        // Clamp span to source bounds
        let start = diag.span.start.min(source.len());
        let end = diag.span.end.min(source.len()).max(start);

        let mut report: ariadne::ReportBuilder<'_, (&str, std::ops::Range<usize>)> =
            Report::build(kind, (module, start..end)).with_message(&diag.message);

        // Primary label
        let primary_label = Label::new((module, start..end))
            .with_message(&diag.message)
            .with_color(primary_color);
        report = report.with_label(primary_label);

        // Secondary labels
        for label in &diag.labels {
            let label_start = label.span.start.min(source.len());
            let label_end = label.span.end.min(source.len()).max(label_start);
            let secondary_color = colors.next();
            let secondary_label = Label::new((module, label_start..label_end))
                .with_message(&label.message)
                .with_color(secondary_color);
            report = report.with_label(secondary_label);
        }

        // Help text
        if let Some(ref help) = diag.help {
            report = report.with_help(help);
        }

        // Suggestion
        if let Some(ref suggestion) = diag.suggestion {
            let note = format!("{}: `{}`", suggestion.message, suggestion.replacement);
            report = report.with_note(note);
        }

        let report = report.finish();
        let _ = report.eprint((module, src.clone()));
    }
}
