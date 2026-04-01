use std::fs;

use crate::detect::Lang;
use crate::files;
use crate::mapping;
use crate::minify::{self, MinifyOptions};
use crate::parse;
use crate::relevance::{self, Symbol, SymbolKind};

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

/// Extract relevant context from source code within a byte budget.
///
/// 1. Parse the AST and extract symbols
/// 2. Score symbols by relevance to the query
/// 3. Include symbols by score until budget is exhausted
/// 4. Minify the included code
pub fn extract_context(
    source: &str,
    lang: Lang,
    query: &str,
    budget_bytes: usize,
) -> Result<BudgetResult, String> {
    let tree = parse::parse(source, lang).map_err(|e| e.to_string())?;
    let root = tree.root_node();
    let source_bytes = source.as_bytes();

    // Extract and score symbols
    let mut symbols = relevance::extract_symbols(root, source_bytes, lang);
    relevance::score_symbols(&mut symbols, source, query);

    // Sort by score descending (highest relevance first)
    symbols.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let symbols_total = symbols.len();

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
    let opts = MinifyOptions::default();
    let minified = minify::minify(&output, lang, &opts).unwrap_or_else(|_| minify::MinifyResult {
        output: output.clone(),
        original_bytes: output.len(),
        minified_bytes: output.len(),
    });

    let mut final_output = minified.output;

    // Enforce byte budget by truncating if needed
    if final_output.len() > budget_bytes {
        // Truncate at the last complete line within budget
        if let Some(pos) = final_output[..budget_bytes].rfind('\n') {
            final_output.truncate(pos + 1);
        } else {
            final_output.truncate(budget_bytes);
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
    pub output_bytes: usize,
    pub symbols_included: usize,
    pub symbols_total: usize,
    pub files_processed: usize,
    pub file_maps: Vec<mapping::FileMap>,
}

/// Extract relevant context from files/directories/globs within a byte budget.
///
/// Discovers source files from the given patterns, extracts context from each
/// file ranked by relevance to the query, and returns the combined output
/// within the byte budget.
pub fn context_from_paths(
    patterns: &[String],
    query: &str,
    budget_bytes: usize,
    lang_override: Option<&str>,
    markers: bool,
) -> Result<MultiContextResult, String> {
    let file_list = files::collect_paths(patterns, lang_override)?;
    if file_list.is_empty() {
        return Err("no source files found matching the given paths".to_string());
    }

    let mut total_output = String::new();
    let mut remaining_budget = budget_bytes;
    let mut total_original = 0usize;
    let mut total_symbols_included = 0usize;
    let mut total_symbols = 0usize;
    let mut file_maps = Vec::new();

    for (path, lang) in &file_list {
        if remaining_budget == 0 {
            break;
        }

        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

        let result = extract_context(&source, *lang, query, remaining_budget)?;

        total_original += result.original_bytes;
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

            total_output.push_str(&output_chunk);
            remaining_budget = remaining_budget.saturating_sub(result.output_bytes);
        }
    }

    let output_bytes = total_output.len();
    Ok(MultiContextResult {
        output: total_output,
        original_bytes: total_original,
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
        let result = extract_context(source, Lang::Python, "fix authentication", 10000).unwrap();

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
        // Very tight budget
        let result = extract_context(source, Lang::Python, "foo bar baz", 30).unwrap();
        assert!(result.output_bytes <= 30);
    }

    #[test]
    fn no_query_includes_all() {
        let source = r#"def foo():
    pass

def bar():
    pass
"#;
        let result = extract_context(source, Lang::Python, "", 10000).unwrap();
        assert!(result.output.contains("foo"));
        assert!(result.output.contains("bar"));
    }
}
