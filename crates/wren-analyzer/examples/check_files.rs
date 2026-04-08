use std::fs;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dirs: Vec<&str> = if args.len() > 1 {
        args[1..].iter().map(String::as_str).collect()
    } else {
        vec!["examples"]
    };

    let mut total_files = 0;
    let mut files_with_diags = 0;
    let mut total_errors = 0;
    let mut total_warnings = 0;

    for dir in &dirs {
        let dir_path = Path::new(dir);
        if !dir_path.exists() {
            eprintln!("Directory not found: {dir}");
            continue;
        }
        walk_wren_files(
            dir_path,
            &mut total_files,
            &mut files_with_diags,
            &mut total_errors,
            &mut total_warnings,
        );
    }

    println!("\n--- Summary ---");
    println!(
        "{total_files} files checked, {files_with_diags} with diagnostics ({total_errors} errors, {total_warnings} warnings)"
    );
}

fn walk_wren_files(
    dir: &Path,
    total_files: &mut usize,
    files_with_diags: &mut usize,
    total_errors: &mut usize,
    total_warnings: &mut usize,
) {
    let mut entries: Vec<_> = fs::read_dir(dir).unwrap().filter_map(Result::ok).collect();
    entries.sort_by_key(fs::DirEntry::path);

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            walk_wren_files(
                path.as_path(),
                total_files,
                files_with_diags,
                total_errors,
                total_warnings,
            );
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("wren") {
            continue;
        }
        let source = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        *total_files += 1;
        let diagnostics = wren_analyzer::analyze(&source);
        if !diagnostics.is_empty() {
            *files_with_diags += 1;
            println!("\n=== {} ===", path.display());
            for d in &diagnostics {
                let (line, col) = line_col(&source, d.span.start);
                let sev = match d.severity {
                    wren_analyzer::Severity::Error => {
                        *total_errors += 1;
                        "error"
                    }
                    wren_analyzer::Severity::Warning => {
                        *total_warnings += 1;
                        "warning"
                    }
                    _ => {
                        *total_warnings += 1;
                        "info"
                    }
                };
                println!("  L{}:{}: [{}] {}", line, col, sev, d.message);
            }
        }
    }
}

fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1;
    let mut col = 1;
    for (i, c) in source.chars().enumerate() {
        if i >= offset {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}
