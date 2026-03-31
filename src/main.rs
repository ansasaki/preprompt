use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use clap::{Parser, Subcommand};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::minify::{self, MinifyOptions};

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

        if stats {
            print_minify_stats("<stdin>", &result);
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

            if stats {
                print_minify_stats(&path.display().to_string(), &result);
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
        eprintln!(
            "Context: {orig} bytes → {out} bytes ({savings:.1}% savings), \
             {inc}/{total} symbols included, {files} files processed",
            orig = total_original,
            out = total_output.len(),
            savings = if total_original > 0 {
                (1.0 - (total_output.len() as f64 / total_original as f64)) * 100.0
            } else {
                0.0
            },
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

fn print_minify_stats(name: &str, result: &minify::MinifyResult) {
    eprintln!(
        "{name}: {orig} bytes → {min} bytes ({savings:.1}% savings)",
        orig = result.original_bytes,
        min = result.minified_bytes,
        savings = result.savings_percent(),
    );
}
