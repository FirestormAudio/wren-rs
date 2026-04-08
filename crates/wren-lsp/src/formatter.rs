//! Formatter — basic code formatting for Wren files.
//!
//! Performs simple, non-destructive formatting:
//! - Normalise line endings to `\n`
//! - Trim trailing whitespace from each line
//! - Ensure file ends with a single newline
//! - Normalise indentation (spaces only, configurable width)
//! - Collapse multiple blank lines into at most two

/// Format a Wren source string, returning the formatted version.
pub fn format(source: &str, tab_size: u32) -> String {
    let tab = " ".repeat(tab_size as usize);
    let mut lines: Vec<String> = Vec::new();
    let mut consecutive_blank = 0u32;

    for raw_line in source.split('\n') {
        // Trim trailing whitespace and \r
        let line = raw_line.trim_end();

        // Replace leading tabs with spaces
        let trimmed = line.trim_start();
        let leading_ws = &line[..line.len() - trimmed.len()];
        let normalized_leading: String = leading_ws.replace('\t', &tab);
        let normalized = format!("{normalized_leading}{trimmed}");

        if trimmed.is_empty() {
            consecutive_blank += 1;
            if consecutive_blank <= 2 {
                lines.push(String::new());
            }
        } else {
            consecutive_blank = 0;
            lines.push(normalized);
        }
    }

    // Remove trailing blank lines, keep exactly one trailing newline
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    let mut result = lines.join("\n");
    result.push('\n');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trailing_whitespace() {
        let input = "var x = 1   \nvar y = 2\t\n";
        let out = format(input, 2);
        assert_eq!(out, "var x = 1\nvar y = 2\n");
    }

    #[test]
    fn test_tabs_to_spaces() {
        let input = "\tvar x = 1\n\t\tvar y = 2\n";
        let out = format(input, 4);
        assert_eq!(out, "    var x = 1\n        var y = 2\n");
    }

    #[test]
    fn test_collapse_blank_lines() {
        let input = "a\n\n\n\n\nb\n";
        let out = format(input, 2);
        assert_eq!(out, "a\n\n\nb\n");
    }

    #[test]
    fn test_no_trailing_newlines() {
        let input = "a\n\n\n";
        let out = format(input, 2);
        assert_eq!(out, "a\n");
    }

    #[test]
    fn test_ensure_trailing_newline() {
        let input = "a";
        let out = format(input, 2);
        assert_eq!(out, "a\n");
    }
}
