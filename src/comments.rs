use tree_sitter::Node;

use crate::detect::Lang;

/// Classification of a comment's semantic value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentKind {
    /// API documentation / docstring (high value, compress)
    ApiDoc,
    /// Intent comment explaining "why" (high value, keep verbatim)
    Intent,
    /// Signal: TODO, FIXME, HACK, SAFETY, XXX (always keep, cheap)
    Signal,
    /// License/copyright header (strip)
    License,
    /// Redundant comment that restates the code (strip)
    Redundant,
    /// Generic comment that doesn't fit other categories
    Generic,
}

/// A comment extracted from the AST with its classification and context.
#[derive(Debug)]
pub struct ClassifiedComment {
    pub kind: CommentKind,
    pub text: String,
    pub start_byte: usize,
    pub end_byte: usize,
    /// Whether this comment should be kept in output.
    pub keep: bool,
}

/// Classify a comment node from the AST.
pub fn classify_comment(node: Node, source: &[u8], lang: Lang) -> ClassifiedComment {
    let text = node.utf8_text(source).unwrap_or("").to_string();
    let start_byte = node.start_byte();
    let end_byte = node.end_byte();

    // Check if it's a Python docstring (string node as first statement in function/class body)
    if lang == Lang::Python && is_python_docstring(node) {
        return ClassifiedComment {
            kind: CommentKind::ApiDoc,
            text,
            start_byte,
            end_byte,
            keep: true,
        };
    }

    let kind = classify_text(&text);
    let keep = matches!(
        kind,
        CommentKind::ApiDoc | CommentKind::Intent | CommentKind::Signal | CommentKind::Generic
    );

    ClassifiedComment {
        kind,
        text,
        start_byte,
        end_byte,
        keep,
    }
}

/// Classify based on comment text content.
fn classify_text(text: &str) -> CommentKind {
    let stripped = strip_comment_markers(text);
    let lower = stripped.trim().to_lowercase();

    // Signal comments: TODO, FIXME, HACK, SAFETY, XXX, NOTE, WARNING
    if is_signal_comment(&lower) {
        return CommentKind::Signal;
    }

    // License/copyright headers
    if is_license_comment(&lower) {
        return CommentKind::License;
    }

    // Doc comments (///, /**, #[doc], rustdoc, jsdoc, godoc)
    if is_doc_comment(text) {
        return CommentKind::ApiDoc;
    }

    // Intent comments: contain reasoning words
    if is_intent_comment(&lower) {
        return CommentKind::Intent;
    }

    CommentKind::Generic
}

/// Strip comment markers (// # /* */ /// /** etc.) to get the content.
fn strip_comment_markers(text: &str) -> &str {
    let t = text.trim();
    // Multi-line: /* ... */ or /** ... */
    if let Some(inner) = t.strip_prefix("/**").or_else(|| t.strip_prefix("/*")) {
        if let Some(inner) = inner.strip_suffix("*/") {
            return inner.trim();
        }
        return inner.trim();
    }
    // Triple-slash (rustdoc)
    if let Some(inner) = t.strip_prefix("///") {
        return inner.trim();
    }
    // Double slash
    if let Some(inner) = t.strip_prefix("//") {
        return inner.trim();
    }
    // Hash (Python, shell)
    if let Some(inner) = t.strip_prefix('#') {
        return inner.trim();
    }
    t
}

fn is_returns_header(section: &str) -> bool {
    section.starts_with("returns")
        || section.starts_with("return")
        || section == "@returns"
        || section == "@return"
}

fn is_raises_header(section: &str) -> bool {
    section.starts_with("raises")
        || section.starts_with("throws")
        || section == "@throws"
        || section == "@raises"
}

fn is_signal_comment(lower: &str) -> bool {
    let signals = [
        "todo", "fixme", "hack", "safety", "xxx", "note:", "warning:", "bug:",
    ];
    signals.iter().any(|s| lower.starts_with(s))
}

fn is_license_comment(lower: &str) -> bool {
    let indicators = [
        "copyright",
        "license",
        "licensed under",
        "spdx-license",
        "all rights reserved",
        "permission is hereby granted",
        "redistribution and use",
    ];
    indicators.iter().any(|s| lower.contains(s))
}

fn is_doc_comment(text: &str) -> bool {
    let t = text.trim();
    t.starts_with("///") || t.starts_with("/**") || t.starts_with("//!") || t.starts_with("/*!")
}

fn is_intent_comment(lower: &str) -> bool {
    let intent_markers = [
        "because",
        "reason:",
        "workaround",
        "we use",
        "we need",
        "this is necessary",
        "important:",
        "ensures",
        "prevents",
        "avoids",
        "required by",
        "due to",
        "in order to",
    ];
    intent_markers.iter().any(|m| lower.contains(m))
}

/// Check if a Python string node is a docstring (first expression in a function/class/module body).
fn is_python_docstring(node: Node) -> bool {
    // Docstring pattern: expression_statement > string, where expression_statement
    // is the first statement in a block (function body, class body, or module).
    if node.kind() != "string" {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() != "expression_statement" {
        return false;
    }
    let Some(grandparent) = parent.parent() else {
        // Top-level module docstring
        return parent.prev_sibling().is_none();
    };
    // Must be first statement in block

    grandparent.kind() == "block"
        && grandparent
            .child(0)
            .is_some_and(|first| first.id() == parent.id())
}

/// Compress a docstring/API doc comment to a shorter form.
/// Strips boilerplate sections (Args, Params, Returns headers with per-param lines)
/// and collapses to a single-line summary.
pub fn compress_doc_comment(text: &str, lang: Lang) -> String {
    match lang {
        Lang::Python => compress_python_docstring(text),
        Lang::Rust => compress_rust_doc(text),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => compress_jsdoc(text),
        Lang::Go => compress_go_doc(text),
    }
}

fn compress_python_docstring(text: &str) -> String {
    // Strip triple-quote markers
    let inner = text
        .trim()
        .strip_prefix("\"\"\"")
        .or_else(|| text.trim().strip_prefix("'''"))
        .unwrap_or(text.trim());
    let inner = inner
        .strip_suffix("\"\"\"")
        .or_else(|| inner.strip_suffix("'''"))
        .unwrap_or(inner);

    compress_docstring_body(inner)
}

fn compress_rust_doc(text: &str) -> String {
    // Collect lines, strip /// or //! prefixes
    let lines: Vec<&str> = text
        .lines()
        .map(|l| {
            let t = l.trim();
            t.strip_prefix("///")
                .or_else(|| t.strip_prefix("//!"))
                .unwrap_or(t)
                .trim()
        })
        .collect();
    let joined = lines.join("\n");
    let compressed = compress_docstring_body(&joined);
    format!("// {compressed}")
}

fn compress_jsdoc(text: &str) -> String {
    // Strip /** ... */ markers and * line prefixes
    let inner = text.trim();
    let inner = inner.strip_prefix("/**").unwrap_or(inner);
    let inner = inner.strip_suffix("*/").unwrap_or(inner);
    let lines: Vec<&str> = inner
        .lines()
        .map(|l| {
            l.trim()
                .strip_prefix("* ")
                .or_else(|| l.trim().strip_prefix('*'))
                .unwrap_or(l.trim())
        })
        .collect();
    let joined = lines.join("\n");
    let compressed = compress_docstring_body(&joined);
    format!("// {compressed}")
}

fn compress_go_doc(text: &str) -> String {
    // Go doc comments are // prefixed lines
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim().strip_prefix("//").unwrap_or(l.trim()).trim())
        .collect();
    let joined = lines.join("\n");
    let compressed = compress_docstring_body(&joined);
    format!("// {compressed}")
}

/// Core docstring compression: extract summary, strip boilerplate sections,
/// keep Raises/Returns/Errors info in compact form.
fn compress_docstring_body(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(|l| l.trim()).collect();
    if lines.iter().all(|l| l.is_empty()) {
        return String::new();
    }

    let mut summary = String::new();
    let mut raises = Vec::new();
    let mut returns = Option::<String>::None;

    // Section headers that signal boilerplate
    let section_headers = [
        "args:",
        "arguments:",
        "params:",
        "parameters:",
        "returns:",
        "return:",
        "raises:",
        "throws:",
        "yields:",
        "yield:",
        "examples:",
        "example:",
        "attributes:",
        "note:",
        "notes:",
        "see also:",
        "@param",
        "@returns",
        "@return",
        "@throws",
        "@raises",
        "@type",
        "@example",
    ];

    let mut in_section = false;
    let mut current_section = "";
    let mut past_first_paragraph = false;

    for line in &lines {
        let lower = line.to_lowercase();

        // Blank line ends the first summary paragraph
        if line.is_empty() {
            if !summary.is_empty() {
                past_first_paragraph = true;
            }
            continue;
        }

        // Check if this starts a new section
        if let Some(header) = section_headers.iter().find(|h| lower.starts_with(*h)) {
            in_section = true;
            current_section = header;

            // Extract inline content from Returns/Raises lines
            let after_header = line[header.len()..].trim();
            if is_returns_header(current_section) && !after_header.is_empty() {
                returns = Some(after_header.to_string());
            } else if is_raises_header(current_section) && !after_header.is_empty() {
                raises.push(after_header.to_string());
            }
            continue;
        }

        if in_section {
            if is_raises_header(current_section) {
                if line.contains(':') {
                    let exception_name = line.split(':').next().unwrap_or("").trim();
                    if !exception_name.is_empty() {
                        raises.push(exception_name.to_string());
                    }
                } else {
                    raises.push(line.to_string());
                }
            } else if is_returns_header(current_section) && returns.is_none() {
                returns = Some(line.to_string());
            }
            continue;
        }

        // Only keep the first paragraph as summary
        if past_first_paragraph {
            continue;
        }

        if !summary.is_empty() {
            summary.push(' ');
        }
        summary.push_str(line);
    }

    // Build compact output
    let mut result = summary;

    if let Some(ret) = returns {
        if !result.is_empty() {
            result.push_str(". ");
        }
        result.push_str(&format!("Returns {ret}"));
    }

    if !raises.is_empty() {
        if !result.is_empty() {
            result.push_str(". ");
        }
        result.push_str(&format!("Raises {}", raises.join(", ")));
    }

    // Ensure it ends with a period
    if !result.ends_with('.') {
        result.push('.');
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_signal_comments() {
        assert_eq!(classify_text("// TODO: fix this"), CommentKind::Signal);
        assert_eq!(classify_text("# FIXME: broken"), CommentKind::Signal);
        assert_eq!(classify_text("// HACK: temporary"), CommentKind::Signal);
        assert_eq!(
            classify_text("// SAFETY: pointer is valid"),
            CommentKind::Signal
        );
    }

    #[test]
    fn classify_license_comments() {
        assert_eq!(
            classify_text("// Copyright 2024 Acme Corp"),
            CommentKind::License
        );
        assert_eq!(
            classify_text("# Licensed under the Apache License"),
            CommentKind::License
        );
    }

    #[test]
    fn classify_doc_comments() {
        assert_eq!(
            classify_text("/// Returns the user ID"),
            CommentKind::ApiDoc
        );
        assert_eq!(
            classify_text("/** @param name The user name */"),
            CommentKind::ApiDoc
        );
    }

    #[test]
    fn classify_intent_comments() {
        assert_eq!(
            classify_text("// We use a mutex here because the hashmap is shared"),
            CommentKind::Intent
        );
        assert_eq!(
            classify_text("# Workaround for upstream bug #123"),
            CommentKind::Intent
        );
    }

    #[test]
    fn compress_python_doc() {
        let doc = r#""""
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
        """"#;
        let compressed = compress_python_docstring(doc);
        assert!(compressed.contains("Authenticate"));
        assert!(compressed.contains("Returns"));
        assert!(compressed.contains("DatabaseError"));
        // Should not contain Args section detail
        assert!(!compressed.contains("username: The username"));
        // Should be significantly shorter
        assert!(compressed.len() < doc.len() / 2);
    }

    #[test]
    fn compress_simple_doc() {
        let doc = r#""""Simple one-liner.""""#;
        let compressed = compress_python_docstring(doc);
        assert_eq!(compressed, "Simple one-liner.");
    }
}
