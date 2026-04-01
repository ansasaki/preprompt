use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use glob::glob;

use crate::detect::Lang;

/// Collect source files from paths, expanding directories recursively.
/// Skips files with unrecognized languages (when no lang_override).
pub fn collect_files(
    paths: &[PathBuf],
    lang_override: Option<&str>,
) -> Result<Vec<(PathBuf, Lang)>, String> {
    let mut files = Vec::new();

    for path in paths {
        if path.is_dir() {
            collect_dir(path, lang_override, &mut files)?;
        } else {
            let lang = match lang_override {
                Some(ext) => {
                    Lang::from_extension(ext).ok_or_else(|| format!("unknown language: {ext}"))?
                }
                None => Lang::from_path(path)
                    .ok_or_else(|| format!("cannot detect language for {}", path.display()))?,
            };
            files.push((path.clone(), lang));
        }
    }

    Ok(files)
}

fn collect_dir(
    dir: &Path,
    lang_override: Option<&str>,
    files: &mut Vec<(PathBuf, Lang)>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
        let path = entry.path();

        if path.is_dir() {
            // Skip hidden directories and common non-source dirs
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.')
                || matches!(
                    name,
                    "node_modules" | "target" | "vendor" | "__pycache__" | "dist" | "build"
                )
            {
                continue;
            }
            collect_dir(&path, lang_override, files)?;
        } else {
            let lang = match lang_override {
                Some(ext) => Lang::from_extension(ext),
                None => Lang::from_path(&path),
            };
            if let Some(lang) = lang {
                files.push((path, lang));
            }
        }
    }

    Ok(())
}

/// Check if a string contains glob metacharacters.
fn is_glob_pattern(s: &str) -> bool {
    s.contains('*') || s.contains('?') || s.contains('[')
}

/// Expand glob patterns into concrete paths.
/// Non-glob strings are returned as-is (literal paths).
pub fn expand_globs(patterns: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();

    for pattern in patterns {
        if is_glob_pattern(pattern) {
            let entries =
                glob(pattern).map_err(|e| format!("invalid glob pattern '{}': {e}", pattern))?;
            let mut matched = false;
            for entry in entries {
                let path = entry.map_err(|e| format!("glob error for '{}': {e}", pattern))?;
                if seen.insert(path.clone()) {
                    paths.push(path);
                    matched = true;
                }
            }
            if !matched {
                return Err(format!("no files matched glob pattern '{}'", pattern));
            }
        } else {
            let path = PathBuf::from(pattern);
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
    }

    Ok(paths)
}

/// Collect source files from glob patterns, file paths, or directories.
/// Combines glob expansion with recursive directory traversal.
pub fn collect_paths(
    patterns: &[String],
    lang_override: Option<&str>,
) -> Result<Vec<(PathBuf, Lang)>, String> {
    let paths = expand_globs(patterns)?;
    collect_files(&paths, lang_override)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn expand_literal_path() {
        let patterns = vec!["src/main.rs".to_string()];
        let result = expand_globs(&patterns).unwrap();
        assert_eq!(result, vec![PathBuf::from("src/main.rs")]);
    }

    #[test]
    fn expand_glob_pattern() {
        let patterns = vec!["src/*.rs".to_string()];
        let result = expand_globs(&patterns).unwrap();
        assert!(!result.is_empty());
        for path in &result {
            assert!(path.extension().and_then(|e| e.to_str()) == Some("rs"));
        }
    }

    #[test]
    fn expand_glob_no_match_errors() {
        let patterns = vec!["nonexistent_dir_xyz/**/*.zzz".to_string()];
        let result = expand_globs(&patterns);
        assert!(result.is_err());
    }

    #[test]
    fn collect_from_directory() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("test.py"), "def foo(): pass\n").unwrap();
        fs::write(dir.path().join("readme.txt"), "hello\n").unwrap();

        let paths = vec![dir.path().to_path_buf()];
        let files = collect_files(&paths, None).unwrap();

        // Should find the .py file but not .txt
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1, Lang::Python);
    }

    #[test]
    fn collect_skips_hidden_dirs() {
        let dir = TempDir::new().unwrap();
        let hidden = dir.path().join(".hidden");
        fs::create_dir(&hidden).unwrap();
        fs::write(hidden.join("secret.py"), "x = 1\n").unwrap();
        fs::write(dir.path().join("visible.py"), "y = 2\n").unwrap();

        let paths = vec![dir.path().to_path_buf()];
        let files = collect_files(&paths, None).unwrap();

        assert_eq!(files.len(), 1);
        assert!(files[0].0.file_name().unwrap().to_str().unwrap() == "visible.py");
    }

    #[test]
    fn deduplicates_glob_results() {
        let patterns = vec!["src/lib.rs".to_string(), "src/lib.rs".to_string()];
        let result = expand_globs(&patterns).unwrap();
        assert_eq!(result.len(), 1);
    }
}
