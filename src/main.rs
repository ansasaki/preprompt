use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use clap::{Parser, Subcommand};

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
}

fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Minify { files, stats, lang } => {
            if let Err(e) = run_minify(&files, stats, lang.as_deref()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn run_minify(files: &[PathBuf], stats: bool, lang_override: Option<&str>) -> Result<(), String> {
    let opts = MinifyOptions::default();

    if files.is_empty() {
        // Read from stdin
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
            print_stats("<stdin>", &result);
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
                print_stats(&path.display().to_string(), &result);
            }

            print!("{}", result.output);
        }
    }

    Ok(())
}

fn print_stats(name: &str, result: &minify::MinifyResult) {
    eprintln!(
        "{name}: {orig} bytes → {min} bytes ({savings:.1}% savings)",
        orig = result.original_bytes,
        min = result.minified_bytes,
        savings = result.savings_percent(),
    );
}
