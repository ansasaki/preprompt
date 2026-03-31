use crate::detect::Lang;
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
