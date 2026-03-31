use tree_sitter::Node;

use crate::detect::Lang;

/// A top-level symbol extracted from source code.
#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// Names referenced within this symbol's body (potential dependencies).
    pub references: Vec<String>,
    /// Relevance score (set during scoring phase).
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Class,
    Struct,
    Trait,
    Interface,
    Enum,
    Constant,
    Import,
    TypeAlias,
}

impl SymbolKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Trait => "trait",
            Self::Interface => "interface",
            Self::Enum => "enum",
            Self::Constant => "constant",
            Self::Import => "import",
            Self::TypeAlias => "type",
        }
    }
}

/// Extract top-level symbols from a parsed AST.
pub fn extract_symbols(root: Node, source: &[u8], lang: Lang) -> Vec<Symbol> {
    let mut symbols = Vec::new();
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        extract_symbol_node(child, source, lang, &mut symbols);
    }

    symbols
}

fn extract_symbol_node(node: Node, source: &[u8], lang: Lang, symbols: &mut Vec<Symbol>) {
    let kind_str = node.kind();

    let symbol_info = match lang {
        Lang::Python => match_python_symbol(node, source, kind_str),
        Lang::Rust => match_rust_symbol(node, source, kind_str),
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            match_js_ts_symbol(node, source, kind_str)
        }
        Lang::Go => match_go_symbol(node, source, kind_str),
    };

    if let Some((name, kind)) = symbol_info {
        let references = collect_references(node, source);
        symbols.push(Symbol {
            name,
            kind,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            start_line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
            references,
            score: 0.0,
        });
    }
}

fn match_python_symbol(node: Node, source: &[u8], kind_str: &str) -> Option<(String, SymbolKind)> {
    match kind_str {
        "function_definition" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Function))
        }
        "class_definition" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Class))
        }
        "import_statement" | "import_from_statement" => {
            let text = node.utf8_text(source).unwrap_or("").to_string();
            Some((text, SymbolKind::Import))
        }
        "expression_statement" => {
            // Check for CONSTANT = value pattern (uppercase assignment)
            if let Some(child) = node.child(0)
                && child.kind() == "assignment"
                && let Some(left) = child.child_by_field_name("left")
            {
                let name = left.utf8_text(source).unwrap_or("");
                if name.chars().all(|c| c.is_uppercase() || c == '_') && !name.is_empty() {
                    return Some((name.to_string(), SymbolKind::Constant));
                }
            }
            None
        }
        _ => None,
    }
}

fn match_rust_symbol(node: Node, source: &[u8], kind_str: &str) -> Option<(String, SymbolKind)> {
    match kind_str {
        "function_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Function))
        }
        "struct_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Struct))
        }
        "enum_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Enum))
        }
        "trait_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Trait))
        }
        "impl_item" => {
            // impl Trait for Type or impl Type
            let type_node = node.child_by_field_name("type")?;
            let name = type_node.utf8_text(source).unwrap_or("").to_string();
            Some((format!("impl {name}"), SymbolKind::Class))
        }
        "type_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::TypeAlias))
        }
        "const_item" | "static_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Constant))
        }
        "use_declaration" => {
            let text = node.utf8_text(source).unwrap_or("").to_string();
            Some((text, SymbolKind::Import))
        }
        "mod_item" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Class)) // treat modules as class-like containers
        }
        _ => None,
    }
}

fn match_js_ts_symbol(node: Node, source: &[u8], kind_str: &str) -> Option<(String, SymbolKind)> {
    match kind_str {
        "function_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Function))
        }
        "class_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Class))
        }
        "interface_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Interface))
        }
        "type_alias_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::TypeAlias))
        }
        "enum_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Enum))
        }
        "import_statement" => {
            let text = node.utf8_text(source).unwrap_or("").to_string();
            Some((text, SymbolKind::Import))
        }
        "export_statement" => {
            // Recurse into the exported declaration
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if let Some(result) = match_js_ts_symbol(child, source, child.kind()) {
                    return Some(result);
                }
            }
            None
        }
        "lexical_declaration" | "variable_declaration" => {
            // const FOO = ... or export const foo = () => ...
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "variable_declarator"
                    && let Some(name_node) = child.child_by_field_name("name")
                {
                    let name = name_node.utf8_text(source).unwrap_or("").to_string();
                    // Check if the value is an arrow function or function expression
                    if let Some(value) = child.child_by_field_name("value") {
                        let vkind = value.kind();
                        if vkind == "arrow_function" || vkind == "function" {
                            return Some((name, SymbolKind::Function));
                        }
                    }
                    // Uppercase = constant
                    if name.chars().all(|c| c.is_uppercase() || c == '_') && !name.is_empty() {
                        return Some((name, SymbolKind::Constant));
                    }
                    return Some((name, SymbolKind::Constant));
                }
            }
            None
        }
        _ => None,
    }
}

fn match_go_symbol(node: Node, source: &[u8], kind_str: &str) -> Option<(String, SymbolKind)> {
    match kind_str {
        "function_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Function))
        }
        "method_declaration" => {
            let name = child_by_field(node, "name", source)?;
            Some((name, SymbolKind::Function))
        }
        "type_declaration" => {
            // type Foo struct { ... } or type Bar interface { ... }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "type_spec" {
                    let name = child_by_field(child, "name", source)?;
                    let type_node = child.child_by_field_name("type");
                    let sym_kind = match type_node.map(|n| n.kind()) {
                        Some("struct_type") => SymbolKind::Struct,
                        Some("interface_type") => SymbolKind::Interface,
                        _ => SymbolKind::TypeAlias,
                    };
                    return Some((name, sym_kind));
                }
            }
            None
        }
        "const_declaration" | "var_declaration" => {
            let text = node.utf8_text(source).unwrap_or("").to_string();
            let name = text.lines().next().unwrap_or("").to_string();
            Some((name, SymbolKind::Constant))
        }
        "import_declaration" => {
            let text = node.utf8_text(source).unwrap_or("").to_string();
            Some((text, SymbolKind::Import))
        }
        _ => None,
    }
}

/// Get a named field's text from a node.
fn child_by_field(node: Node, field: &str, source: &[u8]) -> Option<String> {
    let child = node.child_by_field_name(field)?;
    Some(child.utf8_text(source).unwrap_or("").to_string())
}

/// Collect identifier references within a symbol's body.
/// These represent potential dependencies (function calls, type references, etc.)
fn collect_references(node: Node, source: &[u8]) -> Vec<String> {
    let mut refs = Vec::new();
    collect_references_recursive(node, source, &mut refs);
    refs.sort();
    refs.dedup();
    refs
}

fn collect_references_recursive(node: Node, source: &[u8], refs: &mut Vec<String>) {
    match node.kind() {
        "identifier" | "type_identifier" => {
            if let Ok(text) = node.utf8_text(source) {
                let name = text.to_string();
                // Skip common keywords and builtins
                if !is_common_name(&name) {
                    refs.push(name);
                }
            }
        }
        "call_expression" => {
            // Extract the function name from calls
            if let Some(func) = node.child_by_field_name("function")
                && let Ok(text) = func.utf8_text(source)
            {
                // Handle method calls: obj.method -> "method"
                let name = text.rsplit('.').next().unwrap_or(text);
                if !is_common_name(name) {
                    refs.push(name.to_string());
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_references_recursive(child, source, refs);
    }
}

fn is_common_name(name: &str) -> bool {
    matches!(
        name,
        "self"
            | "Self"
            | "super"
            | "crate"
            | "None"
            | "True"
            | "False"
            | "true"
            | "false"
            | "nil"
            | "null"
            | "undefined"
            | "print"
            | "println"
            | "len"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "i"
            | "j"
            | "k"
            | "x"
            | "y"
            | "n"
            | "e"
            | "f"
            | "s"
            | "Ok"
            | "Err"
            | "Some"
    )
}

/// Score symbols by relevance to a query string.
/// Uses keyword matching: symbols whose name or body text matches query terms
/// get a higher score. Dependency chains propagate relevance.
pub fn score_symbols(symbols: &mut [Symbol], source: &str, query: &str) {
    let query_terms: Vec<String> = tokenize_query(query);
    if query_terms.is_empty() {
        // No query: all symbols get equal score
        for sym in symbols.iter_mut() {
            sym.score = 1.0;
        }
        return;
    }

    // Phase 1: Direct text matching
    for sym in symbols.iter_mut() {
        let sym_text = &source[sym.start_byte..sym.end_byte];
        let name_lower = sym.name.to_lowercase();

        let mut score: f64 = 0.0;
        for term in &query_terms {
            // Name match is worth more than body match
            // Check both directions: term in name, or name in term (handles
            // "authenticate" matching query term "authentication" and vice versa)
            if name_lower.contains(term) || term.contains(name_lower.as_str()) {
                score += 3.0;
            }
            // Also check shared stem (common prefix >= 4 chars)
            let shared = name_lower
                .chars()
                .zip(term.chars())
                .take_while(|(a, b)| a == b)
                .count();
            if shared >= 4 {
                score += 2.0;
            }
            // Body text match
            if sym_text.to_lowercase().contains(term.as_str()) {
                score += 1.0;
            }
        }

        // Imports always get a baseline score (they're cheap and often needed)
        if sym.kind == SymbolKind::Import {
            score = score.max(0.1);
        }

        sym.score = score;
    }

    // Phase 2: Dependency propagation
    // If symbol A has a high score and references symbol B, boost B.
    // Run a few iterations for transitive dependencies.
    for _ in 0..3 {
        // Snapshot current state to avoid borrow conflicts
        let snapshot: Vec<(String, f64, Vec<String>)> = symbols
            .iter()
            .map(|s| (s.name.clone(), s.score, s.references.clone()))
            .collect();

        for sym in symbols.iter_mut() {
            // Boost if a high-scoring symbol references this one
            for (other_name, other_score, other_refs) in &snapshot {
                if *other_score > 0.0
                    && other_name != &sym.name
                    && other_refs.contains(&sym.name)
                    && sym.score == 0.0
                {
                    sym.score += other_score * 0.5;
                }
            }
            // Boost references of this symbol if this symbol is relevant
            if sym.score > 0.0 {
                for reference in &sym.references {
                    if let Some((_, ref_score, _)) =
                        snapshot.iter().find(|(name, _, _)| name == reference)
                        && *ref_score == 0.0
                    {
                        // Will be applied when we process that symbol
                    }
                }
            }
        }
    }
}

/// Tokenize a query string into lowercase terms for matching.
fn tokenize_query(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    #[test]
    fn extract_python_symbols() {
        let source = r#"import os
from pathlib import Path

CONSTANT = 42

class UserManager:
    def __init__(self, db):
        self.db = db

    def find_user(self, username):
        return self.db.query(username)

def authenticate(username, password):
    mgr = UserManager(get_db())
    user = mgr.find_user(username)
    return verify(password, user.hash)
"#;
        let tree = parse::parse(source, Lang::Python).unwrap();
        let symbols = extract_symbols(tree.root_node(), source.as_bytes(), Lang::Python);

        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"authenticate"));
        assert!(names.contains(&"UserManager"));
        assert!(names.contains(&"CONSTANT"));
        assert!(names.iter().any(|n| n.contains("import")));
    }

    #[test]
    fn extract_rust_symbols() {
        let source = r#"use std::collections::HashMap;

const MAX_RETRIES: u32 = 3;

struct User {
    name: String,
    id: u64,
}

trait Authenticator {
    fn verify(&self, password: &str) -> bool;
}

impl User {
    fn new(name: String) -> Self {
        Self { name, id: 0 }
    }
}

fn authenticate(username: &str) -> Option<User> {
    let user = User::new(username.to_string());
    Some(user)
}
"#;
        let tree = parse::parse(source, Lang::Rust).unwrap();
        let symbols = extract_symbols(tree.root_node(), source.as_bytes(), Lang::Rust);

        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"User"));
        assert!(names.contains(&"Authenticator"));
        assert!(names.contains(&"authenticate"));
        assert!(names.contains(&"MAX_RETRIES"));
        assert!(names.iter().any(|n| n.starts_with("impl")));
        assert!(names.iter().any(|n| n.contains("use")));
    }

    #[test]
    fn score_by_query() {
        let source = r#"def authenticate(username, password):
    user = find_user(username)
    return verify(password, user.hash)

def find_user(username):
    return db.query(username)

def render_page(template):
    return html.render(template)
"#;
        let tree = parse::parse(source, Lang::Python).unwrap();
        let mut symbols = extract_symbols(tree.root_node(), source.as_bytes(), Lang::Python);
        score_symbols(&mut symbols, source, "fix authentication bug");

        // authenticate should score highest
        let auth = symbols.iter().find(|s| s.name == "authenticate").unwrap();
        let render = symbols.iter().find(|s| s.name == "render_page").unwrap();
        assert!(auth.score > render.score);

        // find_user should get a boost from dependency propagation (authenticate calls it)
        let find = symbols.iter().find(|s| s.name == "find_user").unwrap();
        assert!(find.score > 0.0);
    }

    #[test]
    fn extract_js_symbols() {
        let source = r#"import { useState } from 'react';

const API_URL = 'https://api.example.com';

function fetchUser(id) {
    return fetch(`${API_URL}/users/${id}`);
}

const handleClick = () => {
    console.log('clicked');
};

class UserService {
    constructor(apiUrl) {
        this.apiUrl = apiUrl;
    }
}
"#;
        let tree = parse::parse(source, Lang::JavaScript).unwrap();
        let symbols = extract_symbols(tree.root_node(), source.as_bytes(), Lang::JavaScript);

        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"fetchUser"));
        assert!(names.contains(&"handleClick"));
        assert!(names.contains(&"UserService"));
    }

    #[test]
    fn extract_go_symbols() {
        let source = r#"package main

import "fmt"

type User struct {
    Name string
    ID   int
}

func NewUser(name string) *User {
    return &User{Name: name}
}

func (u *User) String() string {
    return fmt.Sprintf("%s (%d)", u.Name, u.ID)
}
"#;
        let tree = parse::parse(source, Lang::Go).unwrap();
        let symbols = extract_symbols(tree.root_node(), source.as_bytes(), Lang::Go);

        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"User"));
        assert!(names.contains(&"NewUser"));
        assert!(names.contains(&"String"));
    }
}
