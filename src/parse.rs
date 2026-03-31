use tree_sitter::{Parser, Tree};

use crate::detect::Lang;

/// Parse source code into a tree-sitter Tree.
pub fn parse(source: &str, lang: Lang) -> Result<Tree, ParseError> {
    let mut parser = Parser::new();
    parser
        .set_language(&lang.tree_sitter_language())
        .map_err(|e| ParseError::LanguageError(e.to_string()))?;
    parser.parse(source, None).ok_or(ParseError::ParseFailed)
}

#[derive(Debug)]
pub enum ParseError {
    LanguageError(String),
    ParseFailed,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LanguageError(e) => write!(f, "language setup error: {e}"),
            Self::ParseFailed => write!(f, "tree-sitter parse returned no tree"),
        }
    }
}

impl std::error::Error for ParseError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_python() {
        let source = "def hello():\n    print('hi')\n";
        let tree = parse(source, Lang::Python).unwrap();
        assert_eq!(tree.root_node().kind(), "module");
    }

    #[test]
    fn parse_rust() {
        let source = "fn main() { println!(\"hello\"); }";
        let tree = parse(source, Lang::Rust).unwrap();
        assert_eq!(tree.root_node().kind(), "source_file");
    }

    #[test]
    fn parse_javascript() {
        let source = "function foo() { return 1; }";
        let tree = parse(source, Lang::JavaScript).unwrap();
        assert_eq!(tree.root_node().kind(), "program");
    }

    #[test]
    fn parse_go() {
        let source = "package main\nfunc main() {}";
        let tree = parse(source, Lang::Go).unwrap();
        assert_eq!(tree.root_node().kind(), "source_file");
    }
}
