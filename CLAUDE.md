# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

preprompt is a Rust CLI tool that reduces token consumption for AI code assistants by preprocessing code context. It uses tree-sitter AST parsing to intelligently compress code while preserving semantic meaning — especially comment intent.

## Build & Test Commands

```bash
cargo build              # Build
cargo test               # Run all tests
cargo test <test_name>   # Run a single test, e.g. cargo test minify_python_with_docstring
cargo fmt                # Format (always run before committing)
cargo clippy --all-targets --all-features --workspace -- -D clippy::all  # Lint (must pass clean)
cargo run -- minify <files>           # Minify files
cargo run -- minify --stats <files>   # Minify with before/after byte stats
cargo run -- minify --lang py         # Pipe mode with explicit language
cargo run -- context --query "..." --budget N <files/dirs/globs>  # Extract relevant context (N = token budget)
cargo run -- context --query "..." --byte-budget N <files/dirs/globs>  # Extract with byte budget
cargo run -- context --query "..." --preview <files/dirs/globs>  # Preview: show symbol table of contents
cargo run -- stats                         # Show cumulative token savings and cost estimates
cargo run -- stats --model opus            # Show with opus pricing
cargo run -- stats --reset                 # Reset cumulative stats
cargo run -- minify --map map.json <files>      # Minify and write symbol map
cargo run -- minify --markers <files>           # Minify with structural markers
cargo run -- apply --map map.json --edits edits.json         # Apply edits using symbol map
cargo run -- apply --map map.json --edits edits.json --dry-run  # Preview edits
cargo run -- translate-edit --original src/auth.py --minified min.py --map map.json --old-string "..."  # Translate minified old_string to original
cargo run --bin preprompt -- bench              # Run benchmarks on fixture files
cargo run --bin preprompt -- bench --dir path/  # Benchmark custom directory
```

Always run `cargo fmt` to fix formatting and `cargo clippy --all-targets --all-features --workspace -- -D clippy::all` to check for issues before committing.

## Architecture

Three pipelines:
1. **Minify**: detect language -> parse AST -> classify comments -> apply replacements -> collapse whitespace
2. **Context**: detect language -> parse AST -> extract symbols -> score by query relevance -> enforce token budget -> minify included symbols
3. **Apply (postprompt)**: load symbol map -> resolve edits to original positions -> apply edits to original files

- `detect.rs` — Maps file extensions to tree-sitter grammars. Supports Python, JS, TS, TSX, Rust, Go.
- `parse.rs` — Thin wrapper around tree-sitter that produces ASTs.
- `comments.rs` — Classifies comments into 6 categories (ApiDoc, Intent, Signal, License, Redundant, Generic) and compresses verbose docstrings while preserving meaning. Handles Python/Google/NumPy/Javadoc/rustdoc/JSDoc formats.
- `minify.rs` — Walks the AST, groups consecutive doc comments, applies comment-aware replacements, and collapses blank lines. Handles Python docstrings (expression_statement > string) as a special case.
- `relevance.rs` — Extracts top-level symbols (functions, classes, structs, traits, etc.) from AST. Scores symbols by keyword matching against a query string with stem-aware comparison. Propagates relevance through dependency chains.
- `budget.rs` — Enforces token budgets (primary) and optional byte budgets (secondary) by including symbols ranked by relevance score. Supports preview mode (symbol table of contents). Always includes imports and resolves dependencies.
- `tokens.rs` — Token counting using tiktoken's o200k_base encoding (closest approximation to Claude's tokenizer). Used for budget enforcement, stats, and bench.
- `stats.rs` — Session-level and persistent token accounting. Tracks original/output tokens, calculates savings percentages and cost estimates. Supports Claude API pricing for haiku/sonnet/opus models.
- `mapping.rs` — Symbol map: pairs original and minified positions for each symbol by extracting symbols from both versions and matching by name+kind. Supports structural marker injection (`// @preprompt file:symbol Lstart-end`).
- `postprompt.rs` — Edit application using symbol maps. Supports replace, insert_before, insert_after, and delete actions. Falls back to AST-based symbol lookup when map lookup fails.
- `files.rs` — File collection with glob pattern support. Recursively expands directories, skips hidden/non-source dirs, deduplicates results. Used by both CLI and MCP server.
- `main.rs` — CLI using clap with `minify`, `context`, `bench`, `apply`, `translate-edit`, and `stats` subcommands. Supports `--map`, `--markers`, `--preview` flags, glob patterns, directory scanning with auto-skip of non-source dirs.

## Key Design Decisions

- Comments are NOT simply stripped. They're classified by value: intent/signal comments are preserved, API docs are compressed, license headers and redundant comments are removed.
- Consecutive doc comment lines (e.g., multiple `///` in Rust) are grouped and compressed as a single block.
- Python string literals must not be confused with docstrings — only `expression_statement > string` at the start of function/class/module bodies are treated as docstrings.
- Replacements are applied from end-to-start to keep byte offsets valid; overlapping replacements are deduplicated.
- Relevance scoring uses both substring matching and stem-aware prefix matching (shared prefix >= 4 chars) so "authenticate" matches query "authentication".
- Dependency propagation: if a high-scoring symbol references another symbol, the referenced symbol gets a relevance boost.
- Symbol map uses double-extraction (symbols from original + minified) matched by name+kind, avoiding complex byte-offset tracking. This decouples mapping from minification internals.
- Postprompt edits are applied end-to-start (same pattern as minification) to keep byte offsets valid when multiple edits target the same file.
