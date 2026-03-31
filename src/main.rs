use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{Parser, Subcommand};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::minify::{self, MinifyOptions};
use preprompt::tokens::TokenCounter;

#[derive(Parser)]
#[command(
    name = "preprompt",
    about = "Token-reducing preprocessor for AI code assistant prompts"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Minify source code files using AST-aware comment processing
    Minify {
        /// Source files to minify. If none given, reads from stdin.
        files: Vec<PathBuf>,

        /// Show before/after token statistics
        #[arg(long)]
        stats: bool,

        /// Override language detection (py, rs, js, ts, tsx, go)
        #[arg(long)]
        lang: Option<String>,
    },

    /// Run benchmarks on fixture files showing reduction % and timing
    Bench {
        /// Directory containing fixture files (default: tests/fixtures)
        #[arg(long, default_value = "tests/fixtures")]
        dir: PathBuf,

        /// Query string to use for context extraction benchmarks
        #[arg(long, default_value = "authentication cache request user")]
        query: String,

        /// Byte budget for context extraction benchmarks
        #[arg(long, default_value = "4000")]
        budget: usize,
    },

    /// Extract relevant code context within a byte budget
    Context {
        /// Source files or directories to extract context from
        files: Vec<PathBuf>,

        /// Natural language query to determine relevance
        #[arg(long, short)]
        query: String,

        /// Maximum output size in bytes
        #[arg(long, short, default_value = "4000")]
        budget: usize,

        /// Show extraction statistics
        #[arg(long)]
        stats: bool,

        /// Override language detection (py, rs, js, ts, tsx, go)
        #[arg(long)]
        lang: Option<String>,
    },
}

fn main() {
    let cli = Cli::parse();

    let result = match cli.command {
        Commands::Minify { files, stats, lang } => run_minify(&files, stats, lang.as_deref()),
        Commands::Bench { dir, query, budget } => run_bench(&dir, &query, budget),
        Commands::Context {
            files,
            query,
            budget,
            stats,
            lang,
        } => run_context(&files, &query, budget, stats, lang.as_deref()),
    };

    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run_minify(files: &[PathBuf], stats: bool, lang_override: Option<&str>) -> Result<(), String> {
    let opts = MinifyOptions::default();
    let counter = if stats {
        Some(TokenCounter::new())
    } else {
        None
    };

    if files.is_empty() {
        let mut source = String::new();
        io::stdin()
            .read_to_string(&mut source)
            .map_err(|e| format!("failed to read stdin: {e}"))?;

        let lang = match lang_override {
            Some(ext) => {
                Lang::from_extension(ext).ok_or_else(|| format!("unknown language: {ext}"))?
            }
            None => return Err("--lang is required when reading from stdin".to_string()),
        };

        let result = minify::minify(&source, lang, &opts)?;
        print!("{}", result.output);

        if let Some(ref counter) = counter {
            print_minify_stats("<stdin>", &source, &result, counter);
        }
    } else {
        for path in files {
            let source = fs::read_to_string(path)
                .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

            let lang = match lang_override {
                Some(ext) => {
                    Lang::from_extension(ext).ok_or_else(|| format!("unknown language: {ext}"))?
                }
                None => Lang::from_path(path)
                    .ok_or_else(|| format!("cannot detect language for {}", path.display()))?,
            };

            let result = minify::minify(&source, lang, &opts)?;

            if let Some(ref counter) = counter {
                print_minify_stats(&path.display().to_string(), &source, &result, counter);
            }

            print!("{}", result.output);
        }
    }

    Ok(())
}

fn run_context(
    files: &[PathBuf],
    query: &str,
    budget_bytes: usize,
    stats: bool,
    lang_override: Option<&str>,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("at least one file is required for context extraction".to_string());
    }

    // Process each file and concatenate results within the total budget
    let mut total_output = String::new();
    let mut all_sources = String::new();
    let mut remaining_budget = budget_bytes;
    let mut total_original = 0usize;
    let mut total_symbols_included = 0usize;
    let mut total_symbols = 0usize;

    let file_list = collect_files(files, lang_override)?;

    for (path, lang) in &file_list {
        if remaining_budget == 0 {
            break;
        }

        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

        if stats {
            all_sources.push_str(&source);
        }

        let result = budget::extract_context(&source, *lang, query, remaining_budget)?;

        total_original += result.original_bytes;
        total_symbols_included += result.symbols_included;
        total_symbols += result.symbols_total;

        if !result.output.is_empty() {
            if !total_output.is_empty() {
                total_output.push_str(&format!("\n// --- {} ---\n", path.display()));
            }
            total_output.push_str(&result.output);
            remaining_budget = remaining_budget.saturating_sub(result.output_bytes);
        }
    }

    print!("{total_output}");

    if stats {
        let counter = TokenCounter::new();
        let orig_tokens = counter.count(&all_sources);
        let out_tokens = counter.count(&total_output);
        let byte_savings = if total_original > 0 {
            (1.0 - (total_output.len() as f64 / total_original as f64)) * 100.0
        } else {
            0.0
        };
        let token_savings = if orig_tokens > 0 {
            (1.0 - (out_tokens as f64 / orig_tokens as f64)) * 100.0
        } else {
            0.0
        };
        eprintln!(
            "Context: {orig}B → {out}B ({bs:.1}% bytes), \
             {ot} → {mt} tokens ({ts:.1}% tokens), \
             {inc}/{total} symbols, {files} files",
            orig = total_original,
            out = total_output.len(),
            bs = byte_savings,
            ot = orig_tokens,
            mt = out_tokens,
            ts = token_savings,
            inc = total_symbols_included,
            total = total_symbols,
            files = file_list.len(),
        );
    }

    Ok(())
}

/// Collect files from paths, expanding directories recursively.
fn collect_files(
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
    dir: &PathBuf,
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

fn run_bench(dir: &Path, query: &str, budget_bytes: usize) -> Result<(), String> {
    let dir_path = dir.to_path_buf();
    let files = collect_files(&[dir_path], None)?;
    if files.is_empty() {
        return Err(format!("no source files found in {}", dir.display()));
    }

    let counter = TokenCounter::new();

    eprintln!("preprompt benchmark");
    eprintln!("===================");
    eprintln!();

    // --- Minify benchmarks ---
    eprintln!("Minify:");
    eprintln!(
        "{:<25} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "File", "Orig B", "Min B", "B %", "Orig T", "Min T", "T %", "Time"
    );
    eprintln!("{}", "-".repeat(89));

    let opts = MinifyOptions::default();
    let mut total_original = 0usize;
    let mut total_minified = 0usize;
    let mut total_orig_tokens = 0usize;
    let mut total_min_tokens = 0usize;

    for (path, lang) in &files {
        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

        let start = Instant::now();
        let result = minify::minify(&source, *lang, &opts)?;
        let elapsed = start.elapsed();

        let orig_tokens = counter.count(&source);
        let min_tokens = counter.count(&result.output);

        total_original += result.original_bytes;
        total_minified += result.minified_bytes;
        total_orig_tokens += orig_tokens;
        total_min_tokens += min_tokens;

        let token_savings = if orig_tokens > 0 {
            (1.0 - (min_tokens as f64 / orig_tokens as f64)) * 100.0
        } else {
            0.0
        };

        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        eprintln!(
            "{:<25} {:>8} {:>8} {:>7.1}% {:>8} {:>8} {:>7.1}% {:>6.1}ms",
            name,
            format_bytes(result.original_bytes),
            format_bytes(result.minified_bytes),
            result.savings_percent(),
            orig_tokens,
            min_tokens,
            token_savings,
            elapsed.as_secs_f64() * 1000.0,
        );
    }

    let total_byte_savings = if total_original > 0 {
        (1.0 - (total_minified as f64 / total_original as f64)) * 100.0
    } else {
        0.0
    };
    let total_token_savings = if total_orig_tokens > 0 {
        (1.0 - (total_min_tokens as f64 / total_orig_tokens as f64)) * 100.0
    } else {
        0.0
    };
    eprintln!("{}", "-".repeat(89));
    eprintln!(
        "{:<25} {:>8} {:>8} {:>7.1}% {:>8} {:>8} {:>7.1}%",
        "TOTAL",
        format_bytes(total_original),
        format_bytes(total_minified),
        total_byte_savings,
        total_orig_tokens,
        total_min_tokens,
        total_token_savings,
    );

    // --- Context extraction benchmarks ---
    eprintln!();
    eprintln!("Context extraction (query: \"{query}\", budget: {budget_bytes} bytes):");
    eprintln!(
        "{:<25} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>10} {:>8}",
        "File", "Orig B", "Out B", "B %", "Orig T", "Out T", "T %", "Symbols", "Time"
    );
    eprintln!("{}", "-".repeat(107));

    let mut ctx_total_original = 0usize;
    let mut ctx_total_output = 0usize;
    let mut ctx_total_orig_tokens = 0usize;
    let mut ctx_total_out_tokens = 0usize;

    for (path, lang) in &files {
        let source = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;

        let start = Instant::now();
        let result = budget::extract_context(&source, *lang, query, budget_bytes)?;
        let elapsed = start.elapsed();

        let orig_tokens = counter.count(&source);
        let out_tokens = counter.count(&result.output);

        ctx_total_original += result.original_bytes;
        ctx_total_output += result.output_bytes;
        ctx_total_orig_tokens += orig_tokens;
        ctx_total_out_tokens += out_tokens;

        let token_savings = if orig_tokens > 0 {
            (1.0 - (out_tokens as f64 / orig_tokens as f64)) * 100.0
        } else {
            0.0
        };

        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        eprintln!(
            "{:<25} {:>8} {:>8} {:>7.1}% {:>8} {:>8} {:>7.1}% {:>4}/{:<4} {:>6.1}ms",
            name,
            format_bytes(result.original_bytes),
            format_bytes(result.output_bytes),
            result.savings_percent(),
            orig_tokens,
            out_tokens,
            token_savings,
            result.symbols_included,
            result.symbols_total,
            elapsed.as_secs_f64() * 1000.0,
        );
    }

    let ctx_byte_savings = if ctx_total_original > 0 {
        (1.0 - (ctx_total_output as f64 / ctx_total_original as f64)) * 100.0
    } else {
        0.0
    };
    let ctx_token_savings = if ctx_total_orig_tokens > 0 {
        (1.0 - (ctx_total_out_tokens as f64 / ctx_total_orig_tokens as f64)) * 100.0
    } else {
        0.0
    };
    eprintln!("{}", "-".repeat(107));
    eprintln!(
        "{:<25} {:>8} {:>8} {:>7.1}% {:>8} {:>8} {:>7.1}%",
        "TOTAL",
        format_bytes(ctx_total_original),
        format_bytes(ctx_total_output),
        ctx_byte_savings,
        ctx_total_orig_tokens,
        ctx_total_out_tokens,
        ctx_token_savings,
    );

    Ok(())
}

fn format_bytes(n: usize) -> String {
    if n >= 1024 {
        format!("{:.1}K", n as f64 / 1024.0)
    } else {
        format!("{n}B")
    }
}

fn print_minify_stats(
    name: &str,
    source: &str,
    result: &minify::MinifyResult,
    counter: &TokenCounter,
) {
    let orig_tokens = counter.count(source);
    let min_tokens = counter.count(&result.output);
    let token_savings = if orig_tokens > 0 {
        (1.0 - (min_tokens as f64 / orig_tokens as f64)) * 100.0
    } else {
        0.0
    };
    eprintln!(
        "{name}: {orig}B → {min}B ({bs:.1}% bytes), {ot} → {mt} tokens ({ts:.1}% tokens)",
        orig = result.original_bytes,
        min = result.minified_bytes,
        bs = result.savings_percent(),
        ot = orig_tokens,
        mt = min_tokens,
        ts = token_savings,
    );
}
