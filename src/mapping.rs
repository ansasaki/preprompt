use serde::{Deserialize, Serialize};

use crate::detect::Lang;
use crate::minify::{self, MinifyOptions};
use crate::parse;
use crate::relevance::{self, Symbol};

/// A complete symbol map covering one or more files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolMap {
    pub version: u32,
    pub files: Vec<FileMap>,
}

/// Symbol mapping for a single file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMap {
    pub path: String,
    pub original_bytes: usize,
    pub minified_bytes: usize,
    pub symbols: Vec<SymbolMapping>,
}

/// Maps a single symbol's position between original and minified source.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolMapping {
    pub name: String,
    pub kind: String,
    pub original_lines: (usize, usize),
    pub original_bytes: (usize, usize),
    pub minified_lines: (usize, usize),
    pub minified_bytes: (usize, usize),
}

/// Build a file map by extracting symbols from both original and minified source,
/// then matching them by name and kind.
pub fn build_file_map(
    path: &str,
    original_source: &str,
    minified_source: &str,
    lang: Lang,
) -> Result<FileMap, String> {
    let orig_tree = parse::parse(original_source, lang).map_err(|e| e.to_string())?;
    let orig_symbols =
        relevance::extract_symbols(orig_tree.root_node(), original_source.as_bytes(), lang);

    let min_tree = parse::parse(minified_source, lang).map_err(|e| e.to_string())?;
    let min_symbols =
        relevance::extract_symbols(min_tree.root_node(), minified_source.as_bytes(), lang);

    let mappings = match_symbols(&orig_symbols, &min_symbols);

    Ok(FileMap {
        path: path.to_string(),
        original_bytes: original_source.len(),
        minified_bytes: minified_source.len(),
        symbols: mappings,
    })
}

/// Build a file map by minifying the source first, then matching symbols.
pub fn build_file_map_with_minify(
    path: &str,
    original_source: &str,
    lang: Lang,
) -> Result<(FileMap, String), String> {
    let opts = MinifyOptions::default();
    let result = minify::minify(original_source, lang, &opts)?;
    let file_map = build_file_map(path, original_source, &result.output, lang)?;
    Ok((file_map, result.output))
}

/// Match symbols between original and minified by name+kind.
fn match_symbols(original: &[Symbol], minified: &[Symbol]) -> Vec<SymbolMapping> {
    let mut mappings = Vec::new();

    for orig in original {
        // Find the matching symbol in the minified output by name and kind.
        // If there are duplicates (e.g., overloaded methods), match by order of appearance.
        let matched = minified.iter().find(|m| {
            m.name == orig.name
                && m.kind == orig.kind
                && !mappings.iter().any(|existing: &SymbolMapping| {
                    existing.name == m.name
                        && existing.kind == orig.kind.display_name()
                        && existing.minified_bytes == (m.start_byte, m.end_byte)
                })
        });

        if let Some(min) = matched {
            mappings.push(SymbolMapping {
                name: orig.name.clone(),
                kind: orig.kind.display_name().to_string(),
                original_lines: (orig.start_line, orig.end_line),
                original_bytes: (orig.start_byte, orig.end_byte),
                minified_lines: (min.start_line, min.end_line),
                minified_bytes: (min.start_byte, min.end_byte),
            });
        }
    }

    mappings
}

/// Inject structural marker comments before each symbol in minified output.
/// Returns the marked output.
pub fn inject_markers(minified: &str, file_map: &FileMap) -> String {
    // Collect insertion points: (byte_offset, marker_text)
    let mut insertions: Vec<(usize, String)> = Vec::new();

    for sym in &file_map.symbols {
        if sym.kind == "import" {
            continue; // Don't clutter imports with markers
        }
        let marker = format!(
            "// @preprompt {}:{} L{}-{}\n",
            file_map.path, sym.name, sym.original_lines.0, sym.original_lines.1,
        );
        // Insert at the beginning of the line where the symbol starts in minified output
        let insert_pos = line_start_byte(minified, sym.minified_bytes.0);
        insertions.push((insert_pos, marker));
    }

    // Sort by position descending to apply from end to start
    insertions.sort_by(|a, b| b.0.cmp(&a.0));

    let mut output = minified.to_string();
    for (pos, marker) in &insertions {
        if *pos <= output.len() {
            output.insert_str(*pos, marker);
        }
    }

    output
}

/// Find the byte offset of the start of the line containing `pos`.
fn line_start_byte(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[..pos].rfind('\n').map(|p| p + 1).unwrap_or(0)
}

/// Build a SymbolMap from multiple files.
pub fn build_symbol_map(file_maps: Vec<FileMap>) -> SymbolMap {
    SymbolMap {
        version: 1,
        files: file_maps,
    }
}

/// Find the symbol whose minified byte range contains the given offset.
pub fn find_symbol_at_offset(file_map: &FileMap, offset: usize) -> Option<&SymbolMapping> {
    file_map
        .symbols
        .iter()
        .find(|s| s.minified_bytes.0 <= offset && offset < s.minified_bytes.1)
}

/// Look up a symbol in the map by file path and symbol name.
/// Returns the SymbolMapping if found.
pub fn lookup_symbol<'a>(
    map: &'a SymbolMap,
    file: &str,
    symbol: &str,
) -> Option<&'a SymbolMapping> {
    map.files
        .iter()
        .find(|f| f.path == file)
        .and_then(|f| f.symbols.iter().find(|s| s.name == symbol))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_map_and_match_symbols() {
        let source = r#"# Copyright 2024 Acme Corp. All rights reserved.

def authenticate_user(username, password):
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

def send_email(to, subject, body):
    """Send an email notification."""
    return mailer.send(to, subject, body)
"#;

        let (file_map, minified) =
            build_file_map_with_minify("src/auth.py", source, Lang::Python).unwrap();

        // Should have both symbols mapped
        assert_eq!(file_map.symbols.len(), 2);

        let auth_sym = file_map
            .symbols
            .iter()
            .find(|s| s.name == "authenticate_user")
            .expect("should find authenticate_user");
        assert_eq!(auth_sym.kind, "function");
        // Original starts at line 3
        assert_eq!(auth_sym.original_lines.0, 3);
        // Minified should start at a lower line (license removed)
        assert!(auth_sym.minified_lines.0 < auth_sym.original_lines.0);

        let email_sym = file_map
            .symbols
            .iter()
            .find(|s| s.name == "send_email")
            .expect("should find send_email");
        assert_eq!(email_sym.kind, "function");

        // Verify minified output doesn't have the license
        assert!(!minified.contains("Copyright"));
    }

    #[test]
    fn inject_markers_adds_comments() {
        let source = r#"def foo():
    pass

def bar():
    pass
"#;
        let (file_map, minified) =
            build_file_map_with_minify("test.py", source, Lang::Python).unwrap();
        let marked = inject_markers(&minified, &file_map);

        assert!(marked.contains("// @preprompt test.py:foo"));
        assert!(marked.contains("// @preprompt test.py:bar"));
        // Markers should appear before the function definitions
        let foo_marker_pos = marked.find("// @preprompt test.py:foo").unwrap();
        let foo_def_pos = marked.find("def foo():").unwrap();
        assert!(foo_marker_pos < foo_def_pos);
    }

    #[test]
    fn lookup_finds_symbol() {
        let source = "fn hello() {}\nfn world() {}\n";
        let (file_map, _) = build_file_map_with_minify("test.rs", source, Lang::Rust).unwrap();
        let map = build_symbol_map(vec![file_map]);

        assert!(lookup_symbol(&map, "test.rs", "hello").is_some());
        assert!(lookup_symbol(&map, "test.rs", "world").is_some());
        assert!(lookup_symbol(&map, "test.rs", "missing").is_none());
        assert!(lookup_symbol(&map, "other.rs", "hello").is_none());
    }

    #[test]
    fn symbol_map_serialization() {
        let source = "def foo():\n    pass\n";
        let (file_map, _) = build_file_map_with_minify("test.py", source, Lang::Python).unwrap();
        let map = build_symbol_map(vec![file_map]);

        let json = serde_json::to_string_pretty(&map).unwrap();
        let deserialized: SymbolMap = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.version, 1);
        assert_eq!(deserialized.files.len(), 1);
        assert_eq!(deserialized.files[0].symbols[0].name, "foo");
    }
}
