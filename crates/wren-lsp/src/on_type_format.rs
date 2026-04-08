//! On-type formatting — auto-indent after `{`, dedent after `}`, adjust after `\n`.

use tower_lsp::lsp_types::*;

/// Provide formatting edits when a trigger character is typed.
///
/// Trigger characters: `\n` (newline).
/// After a newline, we look at the previous line to determine indentation:
/// - If the previous line ends with `{`, indent one level deeper.
/// - If the current line starts with `}`, dedent one level.
pub fn on_type_formatting(
    source: &str,
    position: Position,
    trigger: &str,
    tab_size: u32,
) -> Option<Vec<TextEdit>> {
    if trigger != "\n" {
        return None;
    }

    let line = position.line as usize;
    if line == 0 {
        return None;
    }

    let lines: Vec<&str> = source.lines().collect();
    let prev_line_idx = line - 1;
    if prev_line_idx >= lines.len() {
        return None;
    }

    let prev_line = lines[prev_line_idx];
    let prev_indent = leading_spaces(prev_line);
    let prev_trimmed = prev_line.trim_end();

    // Current line (what the user is now on)
    let current_line = if line < lines.len() { lines[line] } else { "" };
    let current_trimmed = current_line.trim_start();

    let indent_str = " ".repeat(tab_size as usize);

    // If previous line ends with `{`, indent deeper
    if prev_trimmed.ends_with('{') {
        let new_indent = if current_trimmed.starts_with('}') {
            // Cursor between { and } — keep same level as opening
            " ".repeat(prev_indent)
        } else {
            " ".repeat(prev_indent + tab_size as usize)
        };

        return Some(vec![TextEdit {
            range: Range {
                start: Position::new(position.line, 0),
                end: Position::new(position.line, leading_spaces(current_line) as u32),
            },
            new_text: new_indent,
        }]);
    }

    // If current line starts with `}`, dedent to match the opening level
    if current_trimmed.starts_with('}') {
        let new_indent = prev_indent.saturating_sub(tab_size as usize);
        let new_indent_str = " ".repeat(new_indent);

        return Some(vec![TextEdit {
            range: Range {
                start: Position::new(position.line, 0),
                end: Position::new(position.line, leading_spaces(current_line) as u32),
            },
            new_text: new_indent_str,
        }]);
    }

    // Otherwise, match previous line's indentation
    if leading_spaces(current_line) != prev_indent {
        let new_indent = " ".repeat(prev_indent);
        return Some(vec![TextEdit {
            range: Range {
                start: Position::new(position.line, 0),
                end: Position::new(position.line, leading_spaces(current_line) as u32),
            },
            new_text: new_indent,
        }]);
    }

    let _ = indent_str; // suppress unused warning
    None
}

fn leading_spaces(s: &str) -> usize {
    s.len() - s.trim_start_matches(' ').len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_indent_after_brace() {
        let src = "class Foo {\n";
        let edits = on_type_formatting(src, Position::new(1, 0), "\n", 2);
        assert!(edits.is_some());
        let edits = edits.unwrap();
        assert_eq!(edits[0].new_text, "  "); // 2-space indent
    }

    #[test]
    fn test_no_format_on_other_trigger() {
        let src = "class Foo {";
        let edits = on_type_formatting(src, Position::new(0, 11), "{", 2);
        assert!(edits.is_none());
    }
}
