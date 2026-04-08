//! Code lens — shows reference counts above classes, methods, and module variables.

use tower_lsp::lsp_types::*;
use wren_analyzer::index::{SymKind, SymbolIndex};

use crate::symbols::span_to_range;

/// Generate code lenses with reference counts for classes, methods, and module vars,
/// plus a "Run" button at the top of the file.
pub fn code_lenses(uri: &Url, index: &SymbolIndex, source: &str) -> Vec<CodeLens> {
    let mut lenses = Vec::new();

    // ▶ Run lens at the very top of the file
    lenses.push(CodeLens {
        range: Range {
            start: Position {
                line: 0,
                character: 0,
            },
            end: Position {
                line: 0,
                character: 0,
            },
        },
        command: Some(Command {
            title: "▶ Run".to_string(),
            command: "wren.runFile".to_string(),
            arguments: Some(vec![serde_json::to_value(uri.as_str()).unwrap()]),
        }),
        data: None,
    });

    for def in &index.definitions {
        // Only show lenses for top-level and member definitions
        if matches!(
            def.kind,
            SymKind::LocalVariable | SymKind::Parameter | SymKind::LoopVariable
        ) {
            continue;
        }

        // Collect reference locations for this symbol.
        let ref_locations: Vec<Location> = index
            .references
            .iter()
            .filter(|r| r.name == def.name)
            .map(|r| Location {
                uri: uri.clone(),
                range: span_to_range(r.span, source),
            })
            .collect();

        let ref_count = ref_locations.len();
        let range = span_to_range(def.name_span, source);

        let title = match ref_count {
            0 => "0 references".to_string(),
            1 => "1 reference".to_string(),
            n => format!("{n} references"),
        };

        lenses.push(CodeLens {
            range,
            command: Some(Command {
                title,
                command: "editor.action.showReferences".to_string(),
                arguments: Some(vec![
                    serde_json::to_value(uri.as_str()).unwrap(),
                    serde_json::to_value(range.start).unwrap(),
                    serde_json::to_value(&ref_locations).unwrap(),
                ]),
            }),
            data: None,
        });
    }

    lenses
}

#[cfg(test)]
mod tests {
    use super::*;
    use wren_analyzer::index::SymbolIndex;

    #[test]
    fn test_code_lens_references() {
        let src = "class Foo {\n  bar() {\n    var x = 1\n  }\n}\nvar f = Foo.bar()";
        let parsed = wren_syntax::parser::parse(src);
        let index = SymbolIndex::build(&parsed.module);
        let uri = Url::parse("file:///test.wren").unwrap();
        let lenses = code_lenses(&uri, &index, src);
        // First lens is the Run button
        let run_lens = &lenses[0];
        let run_cmd = run_lens.command.as_ref().unwrap();
        assert_eq!(run_cmd.command, "wren.runFile");
        // Remaining lenses are reference counts for Foo, bar, f
        let ref_lenses: Vec<_> = lenses.iter().skip(1).collect();
        assert!(
            ref_lenses.len() >= 2,
            "expected ≥2 ref lenses, got {}",
            ref_lenses.len()
        );
        for lens in &ref_lenses {
            let cmd = lens.command.as_ref().unwrap();
            assert_eq!(cmd.command, "editor.action.showReferences");
            assert!(cmd.arguments.is_some());
        }
    }
}
