use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::detect::Lang;
use crate::mapping::{FileMap, SymbolMap, SymbolMapping, find_symbol_at_offset, lookup_symbol};
use crate::parse;
use crate::relevance;

/// A set of edits to apply to original files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditSet {
    pub edits: Vec<Edit>,
}

/// A single edit targeting a symbol in a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edit {
    /// Path to the file (must match a path in the symbol map).
    pub file: String,
    /// Name of the symbol to target.
    pub symbol: String,
    /// Action to perform.
    pub action: EditAction,
    /// Content for replace/insert actions.
    #[serde(default)]
    pub content: String,
}

/// The type of edit to apply.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditAction {
    Replace,
    InsertBefore,
    InsertAfter,
    Delete,
}

/// Result of applying an edit set.
#[derive(Debug)]
pub struct ApplyResult {
    pub files_modified: Vec<String>,
    pub edits_applied: usize,
    pub edits_failed: Vec<(usize, String)>,
}

/// Resolved edit with byte positions in the original file.
struct ResolvedEdit {
    start_byte: usize,
    end_byte: usize,
    action: EditAction,
    content: String,
}

/// Apply edits to original files using the symbol map for position resolution.
///
/// When `dry_run` is true, returns what would change without writing files.
pub fn apply_edits(map: &SymbolMap, edits: &EditSet, dry_run: bool) -> Result<ApplyResult, String> {
    // Group edits by file
    let mut by_file: HashMap<String, Vec<(usize, &Edit)>> = HashMap::new();
    for (i, edit) in edits.edits.iter().enumerate() {
        by_file
            .entry(edit.file.clone())
            .or_default()
            .push((i, edit));
    }

    let mut result = ApplyResult {
        files_modified: Vec::new(),
        edits_applied: 0,
        edits_failed: Vec::new(),
    };

    for (file_path, file_edits) in &by_file {
        let path = Path::new(file_path);
        let source =
            fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", file_path))?;

        // Resolve each edit to byte positions
        let mut resolved: Vec<(usize, ResolvedEdit)> = Vec::new();
        for (idx, edit) in file_edits {
            match resolve_edit(map, edit, &source) {
                Ok(r) => resolved.push((*idx, r)),
                Err(e) => result.edits_failed.push((*idx, e)),
            }
        }

        if resolved.is_empty() {
            continue;
        }

        // Sort by start position descending to apply from end to start
        resolved.sort_by(|a, b| b.1.start_byte.cmp(&a.1.start_byte));

        let mut output = source.clone();
        for (idx, r) in &resolved {
            if r.start_byte > output.len() || r.end_byte > output.len() {
                result
                    .edits_failed
                    .push((*idx, "byte range out of bounds".to_string()));
                continue;
            }

            match r.action {
                EditAction::Replace => {
                    output.replace_range(r.start_byte..r.end_byte, &r.content);
                }
                EditAction::InsertBefore => {
                    let insert_content = if r.content.ends_with('\n') {
                        r.content.clone()
                    } else {
                        format!("{}\n", r.content)
                    };
                    output.insert_str(r.start_byte, &insert_content);
                }
                EditAction::InsertAfter => {
                    let insert_pos = r.end_byte;
                    let insert_content = if r.content.starts_with('\n') {
                        r.content.clone()
                    } else {
                        format!("\n{}", r.content)
                    };
                    output.insert_str(insert_pos, &insert_content);
                }
                EditAction::Delete => {
                    // Delete the symbol and its trailing newline if present
                    let end = if r.end_byte < output.len() && output.as_bytes()[r.end_byte] == b'\n'
                    {
                        r.end_byte + 1
                    } else {
                        r.end_byte
                    };
                    output.replace_range(r.start_byte..end, "");
                }
            }
            result.edits_applied += 1;
        }

        if !dry_run {
            fs::write(path, &output).map_err(|e| format!("failed to write {}: {e}", file_path))?;
        }

        if dry_run {
            eprintln!("--- {} (dry run) ---", file_path);
            eprintln!("{output}");
        }

        result.files_modified.push(file_path.clone());
    }

    Ok(result)
}

/// Resolve an edit to byte positions using the symbol map, with AST fallback.
fn resolve_edit(map: &SymbolMap, edit: &Edit, source: &str) -> Result<ResolvedEdit, String> {
    // Try symbol map first
    if let Some(sym) = lookup_symbol(map, &edit.file, &edit.symbol) {
        return Ok(resolved_from_mapping(sym, edit));
    }

    // Fallback: parse the original file and search for the symbol by name
    let lang = Lang::from_path(Path::new(&edit.file))
        .ok_or_else(|| format!("cannot detect language for {}", edit.file))?;
    let tree = parse::parse(source, lang).map_err(|e| e.to_string())?;
    let symbols = relevance::extract_symbols(tree.root_node(), source.as_bytes(), lang);

    let found = symbols
        .iter()
        .find(|s| s.name == edit.symbol)
        .ok_or_else(|| {
            format!(
                "symbol '{}' not found in map or source for {}",
                edit.symbol, edit.file
            )
        })?;

    Ok(ResolvedEdit {
        start_byte: found.start_byte,
        end_byte: found.end_byte,
        action: edit.action.clone(),
        content: edit.content.clone(),
    })
}

fn resolved_from_mapping(sym: &SymbolMapping, edit: &Edit) -> ResolvedEdit {
    ResolvedEdit {
        start_byte: sym.original_bytes.0,
        end_byte: sym.original_bytes.1,
        action: edit.action.clone(),
        content: edit.content.clone(),
    }
}

/// Translate an old_string from minified-file coordinates back to original-file coordinates.
///
/// Returns the translated old_string that will match the original file,
/// or an error if translation is not possible.
pub fn translate_old_string(
    old_string: &str,
    original_source: &str,
    minified_source: &str,
    file_map: &FileMap,
) -> Result<String, String> {
    // Fast path: old_string already matches original (code-only edits, ~90% of cases)
    if original_source.contains(old_string) {
        return Ok(old_string.to_string());
    }

    // Find old_string in the minified source
    let match_start = minified_source
        .find(old_string)
        .ok_or("old_string not found in minified source")?;
    let match_end = match_start + old_string.len();

    // Find the enclosing symbol
    let sym = find_symbol_at_offset(file_map, match_start)
        .ok_or("old_string falls outside any mapped symbol")?;

    // Verify the entire old_string is within this symbol
    if match_end > sym.minified_bytes.1 {
        return Err("old_string spans multiple symbols — use apply_edits instead".to_string());
    }

    // Extract minified and original symbol text
    let min_text = safe_slice(minified_source, sym.minified_bytes.0, sym.minified_bytes.1)?;
    let orig_text = safe_slice(original_source, sym.original_bytes.0, sym.original_bytes.1)?;

    // Build line-level correspondence by matching code lines
    let min_lines: Vec<&str> = min_text.lines().collect();
    let orig_lines: Vec<&str> = orig_text.lines().collect();

    // Determine which minified lines are covered by old_string
    let rel_start = match_start - sym.minified_bytes.0;
    let rel_end = match_end - sym.minified_bytes.0;
    let first_min_line = min_text[..rel_start].matches('\n').count();
    let last_min_line = min_text[..rel_end.min(min_text.len())]
        .matches('\n')
        .count();

    // Build a mapping from minified line index to original line index
    // by matching identical (trimmed) code lines in order
    let line_map = build_line_map(&min_lines, &orig_lines);

    // Find the original line range corresponding to the minified line range
    let first_orig = line_map
        .iter()
        .find(|(m, _)| *m >= first_min_line)
        .map(|(_, o)| *o);
    let last_orig = line_map
        .iter()
        .rev()
        .find(|(m, _)| *m <= last_min_line)
        .map(|(_, o)| *o);

    match (first_orig, last_orig) {
        (Some(first), Some(last)) => {
            // Expand to include any comment lines immediately before the first matched line
            // and after the last matched line within the symbol
            let expanded_first = expand_backward(&orig_lines, first);
            let expanded_last = expand_forward(&orig_lines, last);

            let result: Vec<&str> = orig_lines[expanded_first..=expanded_last].to_vec();
            Ok(result.join("\n"))
        }
        _ => {
            Err("could not map old_string lines to original — use apply_edits instead".to_string())
        }
    }
}

/// Build an ordered mapping from minified line indices to original line indices
/// by matching identical lines (after trimming).
fn build_line_map(min_lines: &[&str], orig_lines: &[&str]) -> Vec<(usize, usize)> {
    let mut map = Vec::new();
    let mut orig_cursor = 0;

    for (mi, min_line) in min_lines.iter().enumerate() {
        let trimmed = min_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip comment-only lines for matching (they may have been compressed)
        if is_comment_line(trimmed) {
            continue;
        }
        // Find this code line in the original, starting from where we left off
        for (oi, orig_line) in orig_lines.iter().enumerate().skip(orig_cursor) {
            if orig_line.trim() == trimmed {
                map.push((mi, oi));
                orig_cursor = oi + 1;
                break;
            }
        }
    }

    map
}

/// Check if a line is a comment (starts with //, #, /*, or *)
fn is_comment_line(trimmed: &str) -> bool {
    trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("*/")
}

/// Expand backward from `line` to include preceding comment/blank lines within the symbol.
fn expand_backward(lines: &[&str], line: usize) -> usize {
    let mut pos = line;
    while pos > 0 {
        let prev = lines[pos - 1].trim();
        if prev.is_empty()
            || is_comment_line(prev)
            || prev.starts_with("\"\"\"")
            || prev.starts_with("'''")
        {
            pos -= 1;
        } else {
            break;
        }
    }
    pos
}

/// Expand forward from `line` to include following comment/blank lines within the symbol.
fn expand_forward(lines: &[&str], line: usize) -> usize {
    let mut pos = line;
    while pos + 1 < lines.len() {
        let next = lines[pos + 1].trim();
        if next.is_empty()
            || is_comment_line(next)
            || next.starts_with("\"\"\"")
            || next.starts_with("'''")
        {
            pos += 1;
        } else {
            break;
        }
    }
    pos
}

fn safe_slice(s: &str, start: usize, end: usize) -> Result<&str, String> {
    if start > s.len() || end > s.len() || start > end {
        return Err(format!(
            "byte range {start}..{end} out of bounds for string of length {}",
            s.len()
        ));
    }
    Ok(&s[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapping::{build_file_map_with_minify, build_symbol_map};
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn create_temp_file(content: &str) -> NamedTempFile {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f
    }

    #[test]
    fn replace_symbol() {
        let source = "def foo():\n    return 1\n\ndef bar():\n    return 2\n";
        let tmp = create_temp_file(source);
        let path = tmp.path().to_str().unwrap();

        let (file_map, _) = build_file_map_with_minify(path, source, Lang::Python).unwrap();
        let map = build_symbol_map(vec![file_map]);

        let edits = EditSet {
            edits: vec![Edit {
                file: path.to_string(),
                symbol: "foo".to_string(),
                action: EditAction::Replace,
                content: "def foo():\n    return 42\n".to_string(),
            }],
        };

        let result = apply_edits(&map, &edits, false).unwrap();
        assert_eq!(result.edits_applied, 1);
        assert!(result.edits_failed.is_empty());

        let modified = fs::read_to_string(path).unwrap();
        assert!(modified.contains("return 42"));
        assert!(modified.contains("def bar()"));
    }

    #[test]
    fn insert_after_symbol() {
        let source = "def foo():\n    pass\n\ndef bar():\n    pass\n";
        let tmp = create_temp_file(source);
        let path = tmp.path().to_str().unwrap();

        let (file_map, _) = build_file_map_with_minify(path, source, Lang::Python).unwrap();
        let map = build_symbol_map(vec![file_map]);

        let edits = EditSet {
            edits: vec![Edit {
                file: path.to_string(),
                symbol: "foo".to_string(),
                action: EditAction::InsertAfter,
                content: "\ndef helper():\n    pass\n".to_string(),
            }],
        };

        let result = apply_edits(&map, &edits, false).unwrap();
        assert_eq!(result.edits_applied, 1);

        let modified = fs::read_to_string(path).unwrap();
        assert!(modified.contains("def helper()"));
        // foo should still be there
        assert!(modified.contains("def foo()"));
        // helper should appear between foo and bar
        let foo_pos = modified.find("def foo()").unwrap();
        let helper_pos = modified.find("def helper()").unwrap();
        let bar_pos = modified.find("def bar()").unwrap();
        assert!(foo_pos < helper_pos);
        assert!(helper_pos < bar_pos);
    }

    #[test]
    fn delete_symbol() {
        let source = "def foo():\n    pass\n\ndef bar():\n    pass\n";
        let tmp = create_temp_file(source);
        let path = tmp.path().to_str().unwrap();

        let (file_map, _) = build_file_map_with_minify(path, source, Lang::Python).unwrap();
        let map = build_symbol_map(vec![file_map]);

        let edits = EditSet {
            edits: vec![Edit {
                file: path.to_string(),
                symbol: "foo".to_string(),
                action: EditAction::Delete,
                content: String::new(),
            }],
        };

        let result = apply_edits(&map, &edits, false).unwrap();
        assert_eq!(result.edits_applied, 1);

        let modified = fs::read_to_string(path).unwrap();
        assert!(!modified.contains("def foo()"));
        assert!(modified.contains("def bar()"));
    }

    #[test]
    fn dry_run_does_not_modify() {
        let source = "def foo():\n    return 1\n";
        let tmp = create_temp_file(source);
        let path = tmp.path().to_str().unwrap();

        let (file_map, _) = build_file_map_with_minify(path, source, Lang::Python).unwrap();
        let map = build_symbol_map(vec![file_map]);

        let edits = EditSet {
            edits: vec![Edit {
                file: path.to_string(),
                symbol: "foo".to_string(),
                action: EditAction::Replace,
                content: "def foo():\n    return 99\n".to_string(),
            }],
        };

        let result = apply_edits(&map, &edits, true).unwrap();
        assert_eq!(result.edits_applied, 1);

        // File should be unchanged
        let content = fs::read_to_string(path).unwrap();
        assert!(content.contains("return 1"));
        assert!(!content.contains("return 99"));
    }

    #[test]
    fn missing_symbol_reports_failure() {
        let source = "def foo():\n    return 1\n";
        let tmp = create_temp_file(source);
        let path = tmp.path().to_str().unwrap();

        // Empty map — symbol won't be found
        let map = build_symbol_map(vec![]);

        let edits = EditSet {
            edits: vec![Edit {
                file: path.to_string(),
                symbol: "nonexistent".to_string(),
                action: EditAction::Replace,
                content: "replaced".to_string(),
            }],
        };

        let result = apply_edits(&map, &edits, false).unwrap();
        assert_eq!(result.edits_applied, 0);
        assert_eq!(result.edits_failed.len(), 1);
    }

    #[test]
    fn translate_exact_match_fast_path() {
        let original = "def foo():\n    return 1\n\ndef bar():\n    return 2\n";
        let (file_map, minified) =
            build_file_map_with_minify("test.py", original, Lang::Python).unwrap();

        // Code-only old_string matches original directly
        let old_string = "    return 1";
        let result = translate_old_string(old_string, original, &minified, &file_map).unwrap();
        assert_eq!(result, old_string);
    }

    #[test]
    fn translate_compressed_comment() {
        let original = r#"def authenticate_user(username, password):
    """
    Authenticate a user by their username and password.

    This function looks up the user in the database, verifies the
    password hash using bcrypt.

    Args:
        username: The username to authenticate.
        password: The plaintext password to verify.

    Returns:
        The authenticated User object, or None if authentication fails.
    """
    user = db.find_user(username)
    return user
"#;
        let (file_map, minified) =
            build_file_map_with_minify("test.py", original, Lang::Python).unwrap();

        // The minified version has a compressed docstring.
        // An old_string that includes the compressed comment won't match the original.
        // Find a compressed comment line in the minified output.
        assert!(minified.contains("user = db.find_user(username)"));

        // Build an old_string from the minified that includes the compressed comment + code
        let min_lines: Vec<&str> = minified.lines().collect();
        // Find the compressed comment line (should be line 1, after the def)
        let comment_line = min_lines
            .iter()
            .find(|l| l.trim().starts_with('#') && l.contains("Authenticate"))
            .expect("should find compressed comment");

        let old_string = format!("{}\n    user = db.find_user(username)", comment_line);
        let result = translate_old_string(&old_string, original, &minified, &file_map);

        // Should succeed and the result should contain the original docstring + the code line
        assert!(result.is_ok(), "translation should succeed: {:?}", result);
        let translated = result.unwrap();
        assert!(
            translated.contains("user = db.find_user(username)"),
            "should contain the code line"
        );
        assert!(
            original.contains(&translated),
            "translated text should be a substring of the original"
        );
    }

    #[test]
    fn translate_not_found_in_minified() {
        let original = "def foo():\n    pass\n";
        let (file_map, minified) =
            build_file_map_with_minify("test.py", original, Lang::Python).unwrap();

        let result = translate_old_string("nonexistent text", original, &minified, &file_map);
        assert!(result.is_err());
    }
}
