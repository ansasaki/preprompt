use std::fs;

use crate::detect::Lang;
use crate::files;
use crate::mapping;
use crate::minify::{self, MinifyOptions};
use crate::parse;
use crate::relevance::{self, Symbol, SymbolKind};
use crate::tokens::TokenCounter;

/// Options for context extraction budget enforcement.
#[derive(Debug, Clone)]
pub struct ContextOptions {
    /// Primary budget: maximum number of tokens in output (default: 1000).
    pub token_budget: usize,
    /// Optional secondary budget: maximum bytes in output.
    pub byte_budget: Option<usize>,
}

impl Default for ContextOptions {
    fn default() -> Self {
        Self {
            token_budget: 1000,
            byte_budget: None,
        }
    }
}

/// Result of budget-constrained context extraction.
#[derive(Debug)]
pub struct BudgetResult {
    pub output: String,
    pub original_bytes: usize,
    pub output_bytes: usize,
    pub symbols_included: usize,
    pub symbols_total: usize,
}

impl BudgetResult {
    pub fn savings_percent(&self) -> f64 {
        if self.original_bytes == 0 {
            return 0.0;
        }
        (1.0 - (self.output_bytes as f64 / self.original_bytes as f64)) * 100.0
    }
}

/// A symbol entry in a preview result.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PreviewSymbol {
    pub file: String,
    pub name: String,
    pub kind: String,
    pub lines: (usize, usize),
    pub bytes: usize,
    pub tokens: usize,
    pub score: f64,
}

/// Result of preview mode — a table of contents of available symbols.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PreviewResult {
    pub files: usize,
    pub symbols_total: usize,
    pub symbols_relevant: usize,
    pub total_bytes: usize,
    pub total_tokens: usize,
    pub symbols: Vec<PreviewSymbol>,
}

/// Parse and score symbols from source code (shared by extract and preview).
fn parse_and_score(source: &str, lang: Lang, query: &str) -> Result<(Vec<Symbol>, usize), String> {
    let tree = parse::parse(source, lang).map_err(|e| e.to_string())?;
    let root = tree.root_node();
    let source_bytes = source.as_bytes();

    let mut symbols = relevance::extract_symbols(root, source_bytes, lang);
    relevance::score_symbols(&mut symbols, source, query);

    symbols.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let total = symbols.len();
    Ok((symbols, total))
}

/// Preview available symbols from source code without extracting full content.
pub fn preview_context(
    source: &str,
    lang: Lang,
    query: &str,
    file_path: &str,
) -> Result<PreviewResult, String> {
    let (symbols, symbols_total) = parse_and_score(source, lang, query)?;
    let counter = TokenCounter::new();

    let mut preview_symbols = Vec::new();
    let mut total_bytes = 0usize;
    let mut total_tokens = 0usize;

    for sym in &symbols {
        if sym.score <= 0.0 {
            continue;
        }
        let sym_text = &source[sym.start_byte..sym.end_byte];
        let sym_bytes = sym_text.len();
        let sym_tokens = counter.count(sym_text);
        total_bytes += sym_bytes;
        total_tokens += sym_tokens;

        preview_symbols.push(PreviewSymbol {
            file: file_path.to_string(),
            name: sym.name.clone(),
            kind: sym.kind.display_name().to_string(),
            lines: (sym.start_line, sym.end_line),
            bytes: sym_bytes,
            tokens: sym_tokens,
            score: sym.score,
        });
    }

    Ok(PreviewResult {
        files: 1,
        symbols_total,
        symbols_relevant: preview_symbols.len(),
        total_bytes,
        total_tokens,
        symbols: preview_symbols,
    })
}

/// Preview available symbols from files/directories/globs.
pub fn preview_from_paths(
    patterns: &[String],
    query: &str,
    lang_override: Option<&str>,
) -> Result<PreviewResult, String> {
    let file_list = files::collect_paths(patterns, lang_override)?;
    if file_list.is_empty() {
        return Err("no source files found matching the given paths".to_string());
    }

    let mut all_symbols = Vec::new();
    let mut total_bytes = 0usize;
    let mut total_tokens = 0usize;
    let mut symbols_total = 0usize;

    for (path, lang) in &file_list {
        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let path_str = path.display().to_string();
        let result = preview_context(&source, *lang, query, &path_str)?;
        symbols_total += result.symbols_total;
        total_bytes += result.total_bytes;
        total_tokens += result.total_tokens;
        all_symbols.extend(result.symbols);
    }

    // Re-sort all symbols by score descending
    all_symbols.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    Ok(PreviewResult {
        files: file_list.len(),
        symbols_total,
        symbols_relevant: all_symbols.len(),
        total_bytes,
        total_tokens,
        symbols: all_symbols,
    })
}

/// Extract relevant context from source code within a token budget.
///
/// 1. Parse the AST and extract symbols
/// 2. Score symbols by relevance to the query
/// 3. Include symbols by score until budget is exhausted
/// 4. Minify the included code
pub fn extract_context(
    source: &str,
    lang: Lang,
    query: &str,
    opts: &ContextOptions,
) -> Result<BudgetResult, String> {
    let (symbols, symbols_total) = parse_and_score(source, lang, query)?;

    // If no non-import symbols scored above 0, the query didn't match anything.
    // Fall back to including all symbols (same as empty query) so the budget
    // still returns useful content rather than nothing.
    let has_relevant = symbols
        .iter()
        .any(|s| s.kind != SymbolKind::Import && s.score > 0.0);
    let symbols = if !has_relevant {
        symbols
            .into_iter()
            .map(|mut s| {
                s.score = 1.0;
                s
            })
            .collect()
    } else {
        symbols
    };

    // Separate imports from other symbols (imports are always cheap to include)
    let (imports, mut other): (Vec<Symbol>, Vec<Symbol>) = symbols
        .into_iter()
        .partition(|s| s.kind == SymbolKind::Import);

    // Build output: start with imports, then add symbols by relevance until budget
    let mut included_ranges: Vec<(usize, usize)> = Vec::new();

    // Always include imports (they're small and needed for context)
    for sym in &imports {
        included_ranges.push((sym.start_byte, sym.end_byte));
    }

    // Collect names of included symbols for dependency resolution
    let mut included_names: Vec<String> = imports.iter().map(|s| s.name.clone()).collect();

    // Add symbols by relevance score
    for sym in &other {
        if sym.score <= 0.0 {
            continue;
        }
        included_ranges.push((sym.start_byte, sym.end_byte));
        included_names.push(sym.name.clone());
    }

    // Dependency pass: include symbols referenced by already-included symbols
    // that weren't included by score alone
    let mut added = true;
    while added {
        added = false;
        // Collect references from all included symbols
        let referenced_names: Vec<String> = other
            .iter()
            .chain(imports.iter())
            .filter(|s| included_names.contains(&s.name))
            .flat_map(|s| s.references.clone())
            .collect();

        for sym in &mut other {
            if sym.score > 0.0 {
                continue; // Already included
            }
            if referenced_names.contains(&sym.name) {
                sym.score = 0.01; // Mark as included
                included_ranges.push((sym.start_byte, sym.end_byte));
                included_names.push(sym.name.clone());
                added = true;
            }
        }
    }

    // Sort ranges by position for output ordering
    included_ranges.sort_by_key(|r| r.0);

    // Build the output by extracting included ranges
    let mut output = String::new();
    for (start, end) in &included_ranges {
        if *start < source.len() && *end <= source.len() {
            let snippet = &source[*start..*end];
            if !output.is_empty() && !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(snippet);
            if !snippet.ends_with('\n') {
                output.push('\n');
            }
        }
    }

    // Apply minification to the extracted context
    let min_opts = MinifyOptions::default();
    let minified =
        minify::minify(&output, lang, &min_opts).unwrap_or_else(|_| minify::MinifyResult {
            output: output.clone(),
            original_bytes: output.len(),
            minified_bytes: output.len(),
        });

    let mut final_output = minified.output;

    // Enforce token budget by truncating if needed
    let counter = TokenCounter::new();
    let current_tokens = counter.count(&final_output);
    if current_tokens > opts.token_budget {
        // Truncate line by line until within budget
        let lines: Vec<&str> = final_output.lines().collect();
        let mut truncated = String::new();
        for line in &lines {
            let candidate = if truncated.is_empty() {
                format!("{line}\n")
            } else {
                format!("{truncated}{line}\n")
            };
            if counter.count(&candidate) > opts.token_budget {
                break;
            }
            truncated = candidate;
        }
        final_output = truncated;
    }

    // Enforce optional byte budget
    if let Some(byte_budget) = opts.byte_budget
        && final_output.len() > byte_budget
    {
        if let Some(pos) = final_output[..byte_budget].rfind('\n') {
            final_output.truncate(pos + 1);
        } else {
            final_output.truncate(byte_budget);
        }
    }

    let output_bytes = final_output.len();
    Ok(BudgetResult {
        output: final_output,
        original_bytes: source.len(),
        output_bytes,
        symbols_included: included_ranges.len(),
        symbols_total,
    })
}

/// Result of multi-file context extraction.
#[derive(Debug)]
pub struct MultiContextResult {
    pub output: String,
    pub original_bytes: usize,
    pub original_tokens: usize,
    pub output_bytes: usize,
    pub symbols_included: usize,
    pub symbols_total: usize,
    pub files_processed: usize,
    pub file_maps: Vec<mapping::FileMap>,
}

/// Extract relevant context from files/directories/globs within a token budget.
///
/// Discovers source files from the given patterns, extracts context from each
/// file ranked by relevance to the query, and returns the combined output
/// within the budget.
pub fn context_from_paths(
    patterns: &[String],
    query: &str,
    opts: &ContextOptions,
    lang_override: Option<&str>,
    markers: bool,
) -> Result<MultiContextResult, String> {
    let file_list = files::collect_paths(patterns, lang_override)?;
    if file_list.is_empty() {
        return Err("no source files found matching the given paths".to_string());
    }

    let counter = TokenCounter::new();
    let mut total_output = String::new();
    let mut remaining_token_budget = opts.token_budget;
    let mut total_original = 0usize;
    let mut total_original_tokens = 0usize;
    let mut total_symbols_included = 0usize;
    let mut total_symbols = 0usize;
    let mut file_maps = Vec::new();

    for (path, lang) in &file_list {
        if remaining_token_budget == 0 {
            break;
        }

        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

        let per_file_opts = ContextOptions {
            token_budget: remaining_token_budget,
            byte_budget: opts
                .byte_budget
                .map(|b| b.saturating_sub(total_output.len())),
        };
        let result = extract_context(&source, *lang, query, &per_file_opts)?;

        total_original += result.original_bytes;
        total_original_tokens += counter.count(&source);
        total_symbols_included += result.symbols_included;
        total_symbols += result.symbols_total;

        if !result.output.is_empty() {
            if !total_output.is_empty() {
                total_output.push_str(&format!("\n// --- {} ---\n", path.display()));
            }

            let mut output_chunk = result.output.clone();

            let path_str = path.display().to_string();
            let file_map = mapping::build_file_map(&path_str, &source, &result.output, *lang)?;
            if markers {
                output_chunk = mapping::inject_markers(&output_chunk, &file_map);
            }
            file_maps.push(file_map);

            let chunk_tokens = counter.count(&output_chunk);
            remaining_token_budget = remaining_token_budget.saturating_sub(chunk_tokens);
            total_output.push_str(&output_chunk);
        }
    }

    let output_bytes = total_output.len();
    Ok(MultiContextResult {
        output: total_output,
        original_bytes: total_original,
        original_tokens: total_original_tokens,
        output_bytes,
        symbols_included: total_symbols_included,
        symbols_total: total_symbols,
        files_processed: file_list.len(),
        file_maps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_relevant_context() {
        let source = r#"import os

def authenticate(username, password):
    """Verify user credentials."""
    user = find_user(username)
    if user and verify_hash(password, user.hash):
        return user
    return None

def find_user(username):
    """Look up user in database."""
    return db.query(username)

def render_page(template, data):
    """Render an HTML template."""
    return html.render(template, data)

def send_email(to, subject, body):
    """Send an email notification."""
    return mailer.send(to, subject, body)
"#;
        let opts = ContextOptions {
            token_budget: 10000,
            byte_budget: None,
        };
        let result = extract_context(source, Lang::Python, "fix authentication", &opts).unwrap();

        // Should include authenticate and find_user (dependency)
        assert!(result.output.contains("authenticate"));
        assert!(result.output.contains("find_user"));
        // render_page and send_email are unrelated
        assert!(!result.output.contains("render_page"));
        assert!(!result.output.contains("send_email"));
        assert!(result.symbols_included < result.symbols_total);
    }

    #[test]
    fn budget_truncation() {
        let source = r#"def foo():
    pass

def bar():
    pass

def baz():
    pass
"#;
        // Very tight budget (5 tokens)
        let opts = ContextOptions {
            token_budget: 5,
            byte_budget: None,
        };
        let result = extract_context(source, Lang::Python, "foo bar baz", &opts).unwrap();
        // With a 5-token budget, output should be small
        assert!(result.output_bytes < source.len());
    }

    #[test]
    fn no_query_includes_all() {
        let source = r#"def foo():
    pass

def bar():
    pass
"#;
        let opts = ContextOptions {
            token_budget: 10000,
            byte_budget: None,
        };
        let result = extract_context(source, Lang::Python, "", &opts).unwrap();
        assert!(result.output.contains("foo"));
        assert!(result.output.contains("bar"));
    }
}
