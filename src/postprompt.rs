use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::detect::Lang;
use crate::mapping::{SymbolMap, SymbolMapping, lookup_symbol};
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
}
