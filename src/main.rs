use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{Parser, Subcommand};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::mapping;
use preprompt::minify::{self, MinifyOptions};
use preprompt::postprompt::{self, EditSet};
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
    /// Apply edits to original files using a symbol map
    Apply {
        /// Path to the symbol map JSON
        #[arg(long)]
        map: PathBuf,

        /// Path to edits JSON (reads from stdin if not given)
        #[arg(long)]
        edits: Option<PathBuf>,

        /// Show what would change without writing files
        #[arg(long)]
        dry_run: bool,
    },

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

        /// Write symbol map JSON to this file
        #[arg(long)]
        map: Option<PathBuf>,

        /// Inject structural marker comments in output
        #[arg(long)]
        markers: bool,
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

    /// Translate an edit's old_string from minified to original file coordinates
    TranslateEdit {
        /// Path to the original file
        #[arg(long)]
        original: PathBuf,

        /// Path to the minified file
        #[arg(long)]
        minified: PathBuf,

        /// Path to the symbol map JSON for this file
        #[arg(long)]
        map: PathBuf,

        /// The old_string to translate (reads from stdin if not given)
        #[arg(long)]
        old_string: Option<String>,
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

        /// Write symbol map JSON to this file
        #[arg(long)]
        map: Option<PathBuf>,

        /// Inject structural marker comments in output
        #[arg(long)]
        markers: bool,
    },
}

fn main() {
    let cli = Cli::parse();

    let result = match cli.command {
        Commands::Apply {
            map,
            edits,
            dry_run,
        } => run_apply(&map, edits.as_deref(), dry_run),
        Commands::Minify {
            files,
            stats,
            lang,
            map,
            markers,
        } => run_minify(&files, stats, lang.as_deref(), map.as_deref(), markers),
        Commands::TranslateEdit {
            original,
            minified,
            map,
            old_string,
        } => run_translate_edit(&original, &minified, &map, old_string.as_deref()),
        Commands::Bench { dir, query, budget } => run_bench(&dir, &query, budget),
        Commands::Context {
            files,
            query,
            budget,
            stats,
            lang,
            map,
            markers,
        } => run_context(
            &files,
            &query,
            budget,
            stats,
            lang.as_deref(),
            map.as_deref(),
            markers,
        ),
    };

    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run_minify(
    files: &[PathBuf],
    stats: bool,
    lang_override: Option<&str>,
    map_path: Option<&Path>,
    markers: bool,
) -> Result<(), String> {
    let opts = MinifyOptions::default();
    let counter = if stats {
        Some(TokenCounter::new())
    } else {
        None
    };
    let mut file_maps = Vec::new();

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
        let mut output = result.output.clone();

        if map_path.is_some() || markers {
            let file_map = mapping::build_file_map("<stdin>", &source, &result.output, lang)?;
            if markers {
                output = mapping::inject_markers(&output, &file_map);
            }
            file_maps.push(file_map);
        }

        print!("{output}");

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
                None => match Lang::from_path(path) {
                    Some(l) => l,
                    None => {
                        // Unrecognized language: pass through verbatim
                        print!("{source}");
                        continue;
                    }
                },
            };

            let result = minify::minify(&source, lang, &opts)?;
            let mut output = result.output.clone();

            if map_path.is_some() || markers {
                let path_str = path.display().to_string();
                let file_map = mapping::build_file_map(&path_str, &source, &result.output, lang)?;
                if markers {
                    output = mapping::inject_markers(&output, &file_map);
                }
                file_maps.push(file_map);
            }

            if let Some(ref counter) = counter {
                print_minify_stats(&path.display().to_string(), &source, &result, counter);
            }

            print!("{output}");
        }
    }

    if let Some(map_path) = map_path {
        write_symbol_map(&file_maps, map_path)?;
    }

    Ok(())
}

fn run_context(
    files: &[PathBuf],
    query: &str,
    budget_bytes: usize,
    stats: bool,
    lang_override: Option<&str>,
    map_path: Option<&Path>,
    markers: bool,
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
    let mut file_maps = Vec::new();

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

            let mut output_chunk = result.output.clone();

            if map_path.is_some() || markers {
                let path_str = path.display().to_string();
                let file_map = mapping::build_file_map(&path_str, &source, &result.output, *lang)?;
                if markers {
                    output_chunk = mapping::inject_markers(&output_chunk, &file_map);
                }
                file_maps.push(file_map);
            }

            total_output.push_str(&output_chunk);
            remaining_budget = remaining_budget.saturating_sub(result.output_bytes);
        }
    }

    print!("{total_output}");

    if let Some(map_path) = map_path {
        write_symbol_map(&file_maps, map_path)?;
    }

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

fn run_apply(map_path: &Path, edits_path: Option<&Path>, dry_run: bool) -> Result<(), String> {
    let map_json = fs::read_to_string(map_path)
        .map_err(|e| format!("failed to read map {}: {e}", map_path.display()))?;
    let map: mapping::SymbolMap =
        serde_json::from_str(&map_json).map_err(|e| format!("failed to parse map: {e}"))?;

    let edits_json = match edits_path {
        Some(path) => fs::read_to_string(path)
            .map_err(|e| format!("failed to read edits {}: {e}", path.display()))?,
        None => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("failed to read edits from stdin: {e}"))?;
            buf
        }
    };
    let edits: EditSet =
        serde_json::from_str(&edits_json).map_err(|e| format!("failed to parse edits: {e}"))?;

    let result = postprompt::apply_edits(&map, &edits, dry_run)?;

    eprintln!(
        "Applied {applied} edit(s) to {files} file(s)",
        applied = result.edits_applied,
        files = result.files_modified.len(),
    );
    for (idx, err) in &result.edits_failed {
        eprintln!("  edit #{}: {}", idx, err);
    }

    Ok(())
}

fn run_translate_edit(
    original_path: &Path,
    minified_path: &Path,
    map_path: &Path,
    old_string_arg: Option<&str>,
) -> Result<(), String> {
    let original_source = fs::read_to_string(original_path)
        .map_err(|e| format!("failed to read {}: {e}", original_path.display()))?;
    let minified_source = fs::read_to_string(minified_path)
        .map_err(|e| format!("failed to read {}: {e}", minified_path.display()))?;

    let map_json = fs::read_to_string(map_path)
        .map_err(|e| format!("failed to read map {}: {e}", map_path.display()))?;
    let map: mapping::SymbolMap =
        serde_json::from_str(&map_json).map_err(|e| format!("failed to parse map: {e}"))?;

    let old_string = match old_string_arg {
        Some(s) => s.to_string(),
        None => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("failed to read old_string from stdin: {e}"))?;
            buf
        }
    };

    // Find the file map entry for the original file
    let original_path_str = original_path.display().to_string();
    let file_map = map
        .files
        .iter()
        .find(|f| f.path == original_path_str)
        .ok_or_else(|| format!("file '{}' not found in symbol map", original_path_str))?;

    let translated = postprompt::translate_old_string(
        &old_string,
        &original_source,
        &minified_source,
        file_map,
    )?;

    let output = serde_json::json!({ "old_string": translated });
    println!(
        "{}",
        serde_json::to_string(&output).map_err(|e| format!("JSON serialization error: {e}"))?
    );

    Ok(())
}

fn write_symbol_map(file_maps: &[mapping::FileMap], path: &Path) -> Result<(), String> {
    let symbol_map = mapping::build_symbol_map(file_maps.to_vec());
    let json = serde_json::to_string_pretty(&symbol_map)
        .map_err(|e| format!("failed to serialize symbol map: {e}"))?;
    fs::write(path, json).map_err(|e| format!("failed to write map to {}: {e}", path.display()))?;
    eprintln!("Symbol map written to {}", path.display());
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
