use tree_sitter::Node;

use crate::comments::{ClassifiedComment, CommentKind, classify_comment, compress_doc_comment};
use crate::detect::Lang;
use crate::parse;

/// Options for minification.
#[derive(Debug, Clone)]
pub struct MinifyOptions {
    /// Keep signal comments (TODO, FIXME, etc.)
    pub keep_signals: bool,
    /// Keep intent comments (explains "why")
    pub keep_intent: bool,
    /// Compress API doc comments instead of keeping verbatim
    pub compress_docs: bool,
    /// Collapse consecutive blank lines to at most one
    pub collapse_blank_lines: bool,
}

impl Default for MinifyOptions {
    fn default() -> Self {
        Self {
            keep_signals: true,
            keep_intent: true,
            compress_docs: true,
            collapse_blank_lines: true,
        }
    }
}

/// Result of minification with stats.
#[derive(Debug)]
pub struct MinifyResult {
    pub output: String,
    pub original_bytes: usize,
    pub minified_bytes: usize,
}

impl MinifyResult {
    pub fn savings_percent(&self) -> f64 {
        if self.original_bytes == 0 {
            return 0.0;
        }
        (1.0 - (self.minified_bytes as f64 / self.original_bytes as f64)) * 100.0
    }
}

/// Minify source code using AST-aware comment processing.
pub fn minify(source: &str, lang: Lang, opts: &MinifyOptions) -> Result<MinifyResult, String> {
    let tree = parse::parse(source, lang).map_err(|e| e.to_string())?;
    let root = tree.root_node();
    let source_bytes = source.as_bytes();

    // Collect all comment nodes and their replacements
    let mut replacements = collect_replacements(root, source_bytes, lang, opts);

    // Sort by start position (descending) so we can apply from end to start
    replacements.sort_by(|a, b| b.start_byte.cmp(&a.start_byte));

    // Remove overlapping replacements: keep the one covering the wider range
    let mut filtered: Vec<Replacement> = Vec::with_capacity(replacements.len());
    for r in replacements {
        if let Some(last) = filtered.last() {
            // Since sorted descending, last has a higher start_byte.
            // Skip r if it overlaps with last (r.end_byte > last.start_byte).
            if r.end_byte > last.start_byte {
                continue;
            }
        }
        filtered.push(r);
    }

    // Apply replacements from end to start so byte offsets stay valid
    let mut output = source.to_string();
    for replacement in &filtered {
        let start = replacement.start_byte;
        let end = replacement.end_byte;
        if start <= output.len() && end <= output.len() && start <= end {
            output.replace_range(start..end, &replacement.text);
        }
    }

    // Post-process: collapse blank lines
    if opts.collapse_blank_lines {
        output = collapse_blank_lines(&output);
    }

    let minified_bytes = output.len();
    Ok(MinifyResult {
        output,
        original_bytes: source.len(),
        minified_bytes,
    })
}

struct Replacement {
    start_byte: usize,
    end_byte: usize,
    text: String,
}

fn collect_replacements(
    node: Node,
    source: &[u8],
    lang: Lang,
    opts: &MinifyOptions,
) -> Vec<Replacement> {
    let mut replacements = Vec::new();
    let mut skip_until = None;
    collect_replacements_recursive(node, source, lang, opts, &mut replacements, &mut skip_until);
    replacements
}

fn collect_replacements_recursive(
    node: Node,
    source: &[u8],
    lang: Lang,
    opts: &MinifyOptions,
    replacements: &mut Vec<Replacement>,
    skip_until: &mut Option<usize>, // skip nodes already processed as part of a group
) {
    let comment_types = lang.comment_node_types();
    let kind = node.kind();

    // Skip nodes already processed as part of a doc comment group
    if let Some(skip_end) = *skip_until {
        if node.start_byte() < skip_end {
            return;
        }
        *skip_until = None;
    }

    // Handle Python docstrings: expression_statement containing a string
    // as the first statement in a function/class/module body
    if lang == Lang::Python
        && kind == "expression_statement"
        && let Some(string_node) = node.child(0)
        && string_node.kind() == "string"
        && is_python_docstring_expr(node)
    {
        let text = string_node.utf8_text(source).unwrap_or("");
        if opts.compress_docs {
            let compressed = compress_doc_comment(text, lang);
            let indent = get_indent(source, node.start_byte());
            let line_start = source[..node.start_byte()]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            let end = node.end_byte();
            let line_end = if end < source.len() && source[end] == b'\n' {
                end + 1
            } else {
                end
            };
            replacements.push(Replacement {
                start_byte: line_start,
                end_byte: line_end,
                text: format!("{indent}# {compressed}\n"),
            });
        }
        return;
    }

    if comment_types.contains(&kind) {
        // Check if this is a doc comment that should be grouped with siblings
        if is_doc_comment_node(node, source) {
            let group = collect_doc_comment_group(node, source);
            if group.len() > 1 {
                // Process as a grouped doc comment block
                let combined_text: String = group
                    .iter()
                    .map(|n| n.utf8_text(source).unwrap_or(""))
                    .collect::<Vec<_>>()
                    .join("\n");
                let first = group.first().unwrap();
                let last = group.last().unwrap();

                // Check if the group is a license block
                let lower = combined_text.to_lowercase();
                if lower.contains("copyright")
                    || lower.contains("license")
                    || lower.contains("all rights reserved")
                {
                    let line_start = source[..first.start_byte()]
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map(|p| p + 1)
                        .unwrap_or(0);
                    let end = last.end_byte();
                    let line_end = if end < source.len() && source[end] == b'\n' {
                        end + 1
                    } else {
                        end
                    };
                    replacements.push(Replacement {
                        start_byte: line_start,
                        end_byte: line_end,
                        text: String::new(),
                    });
                } else if opts.compress_docs {
                    let compressed = compress_doc_comment(&combined_text, lang);
                    let indent = get_indent(source, first.start_byte());
                    let line_start = source[..first.start_byte()]
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map(|p| p + 1)
                        .unwrap_or(0);
                    let end = last.end_byte();
                    let line_end = if end < source.len() && source[end] == b'\n' {
                        end + 1
                    } else {
                        end
                    };
                    replacements.push(Replacement {
                        start_byte: line_start,
                        end_byte: line_end,
                        text: format!("{indent}{compressed}\n"),
                    });
                }
                // Mark remaining nodes in the group to be skipped
                *skip_until = Some(last.end_byte());
                return;
            }
        }

        let classified = classify_comment(node, source, lang);
        process_single_comment(node, &classified, source, lang, opts, replacements);
        return;
    }

    // Recurse into children
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_replacements_recursive(child, source, lang, opts, replacements, skip_until);
    }
}

/// Check if a comment node is a doc comment (///, /**, //!, etc.)
fn is_doc_comment_node(node: Node, source: &[u8]) -> bool {
    let text = node.utf8_text(source).unwrap_or("").trim_start();
    text.starts_with("///")
        || text.starts_with("//!")
        || text.starts_with("/**")
        || text.starts_with("/*!")
}

/// Collect consecutive doc comment siblings starting from the given node.
fn collect_doc_comment_group<'a>(start: Node<'a>, source: &[u8]) -> Vec<Node<'a>> {
    let mut group = vec![start];
    let mut current = start;
    while let Some(next) = current.next_sibling() {
        if is_doc_comment_node(next, source) {
            group.push(next);
            current = next;
        } else {
            break;
        }
    }
    group
}

fn process_single_comment(
    node: Node,
    classified: &ClassifiedComment,
    source: &[u8],
    lang: Lang,
    opts: &MinifyOptions,
    replacements: &mut Vec<Replacement>,
) {
    match classified.kind {
        CommentKind::License => {
            let start = classified.start_byte;
            let end = classified.end_byte;
            let line_start = source[..start]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            let line_end = if end < source.len() && source[end] == b'\n' {
                end + 1
            } else {
                end
            };
            replacements.push(Replacement {
                start_byte: line_start,
                end_byte: line_end,
                text: String::new(),
            });
        }
        CommentKind::ApiDoc if opts.compress_docs => {
            let compressed = compress_doc_comment(&classified.text, lang);
            if lang == Lang::Python && is_python_docstring_node(node) {
                let parent = node.parent().unwrap();
                let indent = get_indent(source, parent.start_byte());
                let replacement_text = format!("{indent}# {compressed}\n");
                // Compute the full line range for the expression_statement
                let start = parent.start_byte();
                let end = parent.end_byte();
                let line_start = source[..start]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let line_end = if end < source.len() && source[end] == b'\n' {
                    end + 1
                } else {
                    end
                };
                replacements.push(Replacement {
                    start_byte: line_start,
                    end_byte: line_end,
                    text: replacement_text,
                });
            } else {
                replacements.push(Replacement {
                    start_byte: classified.start_byte,
                    end_byte: classified.end_byte,
                    text: compressed,
                });
            }
        }
        CommentKind::Signal if opts.keep_signals => {}
        CommentKind::Intent if opts.keep_intent => {}
        CommentKind::Redundant | CommentKind::Generic => {
            let start = classified.start_byte;
            let end = classified.end_byte;
            let line_start = source[..start]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            let line_end = if end < source.len() && source[end] == b'\n' {
                end + 1
            } else {
                end
            };
            replacements.push(Replacement {
                start_byte: line_start,
                end_byte: line_end,
                text: String::new(),
            });
        }
        _ => {}
    }
}

/// Check if an expression_statement is a Python docstring (first stmt in function/class/module body).
fn is_python_docstring_expr(expr_stmt: Node) -> bool {
    let Some(parent) = expr_stmt.parent() else {
        // Top-level: it's a module docstring if it's the first statement
        return true;
    };
    if parent.kind() == "block" {
        // First statement in a function/class body
        return parent
            .child(0)
            .is_some_and(|first| first.id() == expr_stmt.id());
    }
    if parent.kind() == "module" {
        return parent
            .child(0)
            .is_some_and(|first| first.id() == expr_stmt.id());
    }
    false
}

fn is_python_docstring_node(node: Node) -> bool {
    if node.kind() != "string" {
        return false;
    }
    node.parent()
        .is_some_and(|p| p.kind() == "expression_statement")
}

fn get_indent(source: &[u8], pos: usize) -> String {
    let line_start = source[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|p| p + 1)
        .unwrap_or(0);
    let indent_bytes = &source[line_start..pos];
    String::from_utf8_lossy(indent_bytes)
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect()
}

fn collapse_blank_lines(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut blank_count = 0;

    for line in text.lines() {
        if line.trim().is_empty() {
            blank_count += 1;
            if blank_count <= 1 {
                result.push('\n');
            }
        } else {
            blank_count = 0;
            result.push_str(line);
            result.push('\n');
        }
    }

    // Trim trailing blank lines
    while result.ends_with("\n\n") {
        result.pop();
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minify_python_with_docstring() {
        let source = r#"def authenticate_user(username: str, password: str):
    """
    Authenticate a user by their username and password.

    This function looks up the user in the database, verifies the
    password hash using bcrypt, and returns the User object if
    authentication is successful.

    Args:
        username: The username to authenticate.
        password: The plaintext password to verify.

    Returns:
        The authenticated User object, or None if authentication fails.

    Raises:
        DatabaseError: If the database connection fails.
    """
    user = db.find_user(username)
    return user
"#;
        let result = minify(source, Lang::Python, &MinifyOptions::default()).unwrap();
        assert!(result.output.contains("authenticate_user"));
        assert!(result.output.contains("db.find_user"));
        // Docstring should be compressed
        assert!(!result.output.contains("This function looks up"));
        assert!(!result.output.contains("username: The username"));
        assert!(result.savings_percent() > 20.0);
    }

    #[test]
    fn minify_rust_with_doc_comments() {
        let source = r#"// Copyright 2024 Acme Corp. All rights reserved.
// Licensed under MIT.

/// Returns the user with the given ID.
///
/// This function queries the database for a user matching
/// the provided ID and returns it wrapped in an Option.
///
/// # Arguments
///
/// * `id` - The user ID to look up.
///
/// # Returns
///
/// The user if found, None otherwise.
fn get_user(id: u64) -> Option<User> {
    // Look up in cache first
    db.find(id)
}
"#;
        let result = minify(source, Lang::Rust, &MinifyOptions::default()).unwrap();
        // License should be stripped
        assert!(!result.output.contains("Copyright"));
        assert!(!result.output.contains("Licensed under"));
        // Doc should be compressed
        assert!(!result.output.contains("This function queries"));
        // Code should be preserved
        assert!(result.output.contains("fn get_user"));
        assert!(result.output.contains("db.find(id)"));
    }

    #[test]
    fn minify_keeps_signal_comments() {
        let source = "fn main() {\n    // TODO: implement proper error handling\n    panic!(\"not implemented\");\n}\n";
        let result = minify(source, Lang::Rust, &MinifyOptions::default()).unwrap();
        assert!(result.output.contains("TODO"));
    }

    #[test]
    fn minify_keeps_intent_comments() {
        let source = "fn main() {\n    // We use a Vec here because the data is always small\n    let data: Vec<u8> = vec![];\n}\n";
        let result = minify(source, Lang::Rust, &MinifyOptions::default()).unwrap();
        assert!(result.output.contains("We use a Vec"));
    }

    #[test]
    fn minify_collapses_blank_lines() {
        let source = "fn a() {}\n\n\n\n\nfn b() {}\n";
        let result = minify(source, Lang::Rust, &MinifyOptions::default()).unwrap();
        assert!(!result.output.contains("\n\n\n"));
    }
}
