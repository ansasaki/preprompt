use std::sync::Arc;

use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerInfo},
    schemars, tool, tool_handler, tool_router, transport,
};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::mapping;
use preprompt::minify::{self, MinifyOptions};
use preprompt::postprompt::{self, EditSet};
use preprompt::stats::{self, PersistentStats, SessionStats};
use preprompt::tokens::TokenCounter;

// --- Tool parameter schemas ---

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MinifyParams {
    #[schemars(description = "Source code to minify")]
    code: String,
    #[schemars(description = "Programming language: py, js, ts, tsx, rs, go")]
    lang: String,
    #[schemars(description = "Include symbol map in response (default: false)")]
    map: Option<bool>,
    #[schemars(description = "Inject structural marker comments (default: false)")]
    markers: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ContextParams {
    #[schemars(description = "Source code to extract context from")]
    code: String,
    #[schemars(description = "Programming language: py, js, ts, tsx, rs, go")]
    lang: String,
    #[schemars(description = "Natural language query to determine relevance")]
    query: String,
    #[schemars(description = "Maximum output size in tokens (default: 1000)")]
    budget: Option<usize>,
    #[schemars(description = "Maximum output size in bytes (optional secondary limit)")]
    byte_budget: Option<usize>,
    #[schemars(description = "Include symbol map in response (default: false)")]
    map: Option<bool>,
    #[schemars(description = "Inject structural marker comments (default: false)")]
    markers: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ContextFilesParams {
    #[schemars(
        description = "File paths, directories, or glob patterns (e.g., [\"src/\", \"lib/**/*.py\"])"
    )]
    paths: Vec<String>,
    #[schemars(description = "Natural language query to determine relevance")]
    query: String,
    #[schemars(description = "Maximum output size in tokens (default: 1000)")]
    budget: Option<usize>,
    #[schemars(description = "Maximum output size in bytes (optional secondary limit)")]
    byte_budget: Option<usize>,
    #[schemars(description = "Override language detection (py, rs, js, ts, tsx, go)")]
    lang: Option<String>,
    #[schemars(description = "Include symbol map in response (default: false)")]
    map: Option<bool>,
    #[schemars(description = "Inject structural marker comments (default: false)")]
    markers: Option<bool>,
    #[schemars(
        description = "Preview mode: return symbol table of contents instead of code (default: false)"
    )]
    preview: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ApplyEditsParams {
    #[schemars(description = "Symbol map JSON (from minify/context with map=true)")]
    symbol_map: String,
    #[schemars(
        description = "Edits JSON with format: {\"edits\": [{\"file\": \"...\", \"symbol\": \"...\", \"action\": \"replace|insert_before|insert_after|delete\", \"content\": \"...\"}]}"
    )]
    edits: String,
    #[schemars(description = "Preview changes without writing files (default: false)")]
    dry_run: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct StatsParams {
    #[schemars(
        description = "Model for cost estimation: haiku, sonnet, opus, opus4 (default: from PREPROMPT_MODEL env or sonnet)"
    )]
    model: Option<String>,
}

// --- MCP Server ---

#[derive(Debug, Clone)]
struct PrepromptServer {
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
    session_stats: Arc<SessionStats>,
}

impl PrepromptServer {
    fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            session_stats: Arc::new(SessionStats::new()),
        }
    }

    fn record_persistent(&self, original_tokens: usize, output_tokens: usize) {
        let stats_path = std::path::PathBuf::from(".preprompt/stats.json");
        let mut persistent = PersistentStats::load(&stats_path);
        persistent.accumulate(original_tokens, output_tokens);
        let _ = persistent.save(&stats_path);
    }
}

#[tool_router]
impl PrepromptServer {
    #[tool(
        description = "Minify source code using AST-aware comment processing. Compresses docstrings, preserves intent/signal comments, strips license headers and redundant comments. Set map=true to get a symbol map for use with apply_edits."
    )]
    fn minify(&self, Parameters(params): Parameters<MinifyParams>) -> String {
        let lang = match Lang::from_extension(&params.lang) {
            Some(l) => l,
            None => return format!("error: unknown language '{}'", params.lang),
        };
        let opts = MinifyOptions::default();
        let result = match minify::minify(&params.code, lang, &opts) {
            Ok(r) => r,
            Err(e) => return format!("error: {e}"),
        };

        // Track stats
        let counter = TokenCounter::new();
        let orig_tokens = counter.count(&params.code);
        let out_tokens = counter.count(&result.output);
        self.session_stats.record(orig_tokens, out_tokens, 1);
        self.record_persistent(orig_tokens, out_tokens);

        let want_map = params.map.unwrap_or(false);
        let want_markers = params.markers.unwrap_or(false);

        if !want_map && !want_markers {
            return result.output;
        }

        let file_map = match mapping::build_file_map("<input>", &params.code, &result.output, lang)
        {
            Ok(m) => m,
            Err(e) => return format!("error: {e}"),
        };

        let output = if want_markers {
            mapping::inject_markers(&result.output, &file_map)
        } else {
            result.output
        };

        if want_map {
            let symbol_map = mapping::build_symbol_map(vec![file_map]);
            let resp = serde_json::json!({
                "output": output,
                "symbol_map": symbol_map,
            });
            serde_json::to_string(&resp).unwrap_or_else(|e| format!("error: {e}"))
        } else {
            output
        }
    }

    #[tool(
        description = "Extract only the code relevant to a query, within a token budget. Uses AST-based symbol extraction with relevance scoring and dependency tracking. Set map=true to get a symbol map for use with apply_edits."
    )]
    fn context(&self, Parameters(params): Parameters<ContextParams>) -> String {
        let lang = match Lang::from_extension(&params.lang) {
            Some(l) => l,
            None => return format!("error: unknown language '{}'", params.lang),
        };
        let opts = budget::ContextOptions {
            token_budget: params.budget.unwrap_or(1000),
            byte_budget: params.byte_budget,
        };
        let result = match budget::extract_context(&params.code, lang, &params.query, &opts) {
            Ok(r) => r,
            Err(e) => return format!("error: {e}"),
        };

        // Track stats
        let counter = TokenCounter::new();
        let orig_tokens = counter.count(&params.code);
        let out_tokens = counter.count(&result.output);
        self.session_stats.record(orig_tokens, out_tokens, 1);
        self.record_persistent(orig_tokens, out_tokens);

        let want_map = params.map.unwrap_or(false);
        let want_markers = params.markers.unwrap_or(false);

        if !want_map && !want_markers {
            return result.output;
        }

        let file_map = match mapping::build_file_map("<input>", &params.code, &result.output, lang)
        {
            Ok(m) => m,
            Err(e) => return format!("error: {e}"),
        };

        let output = if want_markers {
            mapping::inject_markers(&result.output, &file_map)
        } else {
            result.output
        };

        if want_map {
            let symbol_map = mapping::build_symbol_map(vec![file_map]);
            let resp = serde_json::json!({
                "output": output,
                "symbol_map": symbol_map,
            });
            serde_json::to_string(&resp).unwrap_or_else(|e| format!("error: {e}"))
        } else {
            output
        }
    }

    #[tool(
        description = "Extract relevant code context from files on disk. Takes file paths, directories, or glob patterns and a natural language query. Returns only the code symbols relevant to the query, within a token budget. Use this to search a codebase for context without reading all files. Set map=true to get a symbol map for use with apply_edits. Set preview=true to get a symbol table of contents instead of code."
    )]
    fn context_files(&self, Parameters(params): Parameters<ContextFilesParams>) -> String {
        let want_map = params.map.unwrap_or(false);
        let want_markers = params.markers.unwrap_or(false);
        let want_preview = params.preview.unwrap_or(false);

        // Preview mode: return symbol table of contents
        if want_preview {
            let result = match budget::preview_from_paths(
                &params.paths,
                &params.query,
                params.lang.as_deref(),
            ) {
                Ok(r) => r,
                Err(e) => return format!("error: {e}"),
            };
            return serde_json::to_string_pretty(&result).unwrap_or_else(|e| format!("error: {e}"));
        }

        let opts = budget::ContextOptions {
            token_budget: params.budget.unwrap_or(1000),
            byte_budget: params.byte_budget,
        };

        let result = match budget::context_from_paths(
            &params.paths,
            &params.query,
            &opts,
            params.lang.as_deref(),
            want_markers,
        ) {
            Ok(r) => r,
            Err(e) => return format!("error: {e}"),
        };

        // Track stats
        let counter = TokenCounter::new();
        let orig_tokens = result.original_tokens;
        let out_tokens = counter.count(&result.output);
        self.session_stats
            .record(orig_tokens, out_tokens, result.files_processed);
        self.record_persistent(orig_tokens, out_tokens);

        if !want_map {
            return result.output;
        }

        let symbol_map = mapping::build_symbol_map(result.file_maps);
        let resp = serde_json::json!({
            "output": result.output,
            "symbol_map": symbol_map,
        });
        serde_json::to_string(&resp).unwrap_or_else(|e| format!("error: {e}"))
    }

    #[tool(
        description = "Apply edits to original files using a symbol map. The symbol map comes from minify/context with map=true. Edits target symbols by name and support replace, insert_before, insert_after, and delete actions."
    )]
    fn apply_edits(&self, Parameters(params): Parameters<ApplyEditsParams>) -> String {
        let map: mapping::SymbolMap = match serde_json::from_str(&params.symbol_map) {
            Ok(m) => m,
            Err(e) => return format!("error: failed to parse symbol map: {e}"),
        };
        let edits: EditSet = match serde_json::from_str(&params.edits) {
            Ok(e) => e,
            Err(e) => return format!("error: failed to parse edits: {e}"),
        };
        let dry_run = params.dry_run.unwrap_or(false);

        match postprompt::apply_edits(&map, &edits, dry_run) {
            Ok(result) => {
                let resp = serde_json::json!({
                    "edits_applied": result.edits_applied,
                    "files_modified": result.files_modified,
                    "edits_failed": result.edits_failed.iter()
                        .map(|(i, e)| serde_json::json!({"index": i, "error": e}))
                        .collect::<Vec<_>>(),
                });
                serde_json::to_string_pretty(&resp).unwrap_or_else(|e| format!("error: {e}"))
            }
            Err(e) => format!("error: {e}"),
        }
    }

    #[tool(
        description = "Get session statistics: total tokens processed, tokens saved, and estimated cost savings. The model parameter controls pricing (haiku=$1/M, sonnet=$3/M, opus=$5/M, opus4=$15/M). Default model comes from PREPROMPT_MODEL env or 'sonnet'."
    )]
    fn stats(&self, Parameters(params): Parameters<StatsParams>) -> String {
        let model = stats::resolve_model(params.model.as_deref());
        let snap = self.session_stats.snapshot();

        let stats_path = std::path::PathBuf::from(".preprompt/stats.json");
        let persistent = PersistentStats::load(&stats_path);

        let resp = serde_json::json!({
            "session": {
                "invocations": snap.invocations,
                "files_processed": snap.files_processed,
                "original_tokens": snap.original_tokens,
                "output_tokens": snap.output_tokens,
                "tokens_saved": snap.tokens_saved,
                "savings_percent": (snap.savings_percent() * 10.0).round() / 10.0,
                "estimated_savings": {
                    "model": model,
                    "input_price_per_million": stats::input_price_per_million(&model),
                    "dollars_saved": (snap.dollars_saved(&model) * 1000.0).round() / 1000.0,
                },
            },
            "cumulative": {
                "invocations": persistent.invocations,
                "original_tokens": persistent.original_tokens,
                "output_tokens": persistent.output_tokens,
                "tokens_saved": persistent.tokens_saved,
                "savings_percent": (persistent.savings_percent() * 10.0).round() / 10.0,
                "estimated_savings": {
                    "model": model,
                    "input_price_per_million": stats::input_price_per_million(&model),
                    "dollars_saved": (persistent.dollars_saved(&model) * 1000.0).round() / 1000.0,
                },
                "first_seen": persistent.first_seen,
                "last_updated": persistent.last_updated,
            },
        });
        serde_json::to_string_pretty(&resp).unwrap_or_else(|e| format!("error: {e}"))
    }
}

#[tool_handler]
impl ServerHandler for PrepromptServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("preprompt: Token-reducing preprocessor for AI code assistant prompts. Minifies code and extracts relevant context using AST analysis. Can apply edits back to original files via symbol maps. Call the 'stats' tool to see session-level token savings and cost estimates.\n\ngitStatus: This is the git status at the start of the conversation. Note that this status is a snapshot in time, and will not update during the conversation.\n\nWhen working with tool results, write down any important information you might need later in your response, as the original tool result may be cleared later.\n\nRecommended workflow:\n1. Use context_files with preview=true to discover relevant symbols before requesting full code. This shows a table of contents with scores, sizes, and token counts — helping you choose the right budget.\n2. Use context_files with map=true and markers=true to extract relevant code with symbol maps. Markers show original file:symbol locations.\n3. Edit original files directly using Claude Code's Edit tool when the changes are straightforward code modifications.\n4. For complex edits targeting specific symbols, use apply_edits with the symbol map from step 2.\n5. Prefer context_files over reading entire files when you need context from a large codebase — it extracts only the relevant symbols within a token budget, saving significant context window space.\n\nQuery tips for context_files:\n- Use specific technical terms that match function/class/symbol names (e.g. \"authentication session token\" not \"all source files\").\n- The query is matched against symbol names and body text. Generic words like \"all\", \"source\", \"files\" won't match anything useful.\n- If you need a broad overview, use preview=true first with a domain-specific query, then refine.")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = PrepromptServer::new();
    let service = server.serve(transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
