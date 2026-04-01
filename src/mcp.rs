use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerInfo},
    schemars, tool, tool_router, transport,
};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::mapping;
use preprompt::minify::{self, MinifyOptions};
use preprompt::postprompt::{self, EditSet};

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
    #[schemars(description = "Maximum output size in bytes (default: 4000)")]
    budget: Option<usize>,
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
    #[schemars(description = "Maximum output size in bytes (default: 4000)")]
    budget: Option<usize>,
    #[schemars(description = "Override language detection (py, rs, js, ts, tsx, go)")]
    lang: Option<String>,
    #[schemars(description = "Include symbol map in response (default: false)")]
    map: Option<bool>,
    #[schemars(description = "Inject structural marker comments (default: false)")]
    markers: Option<bool>,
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

// --- MCP Server ---

#[derive(Debug, Clone)]
struct PrepromptServer {
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

impl PrepromptServer {
    fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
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
        description = "Extract only the code relevant to a query, within a byte budget. Uses AST-based symbol extraction with relevance scoring and dependency tracking. Set map=true to get a symbol map for use with apply_edits."
    )]
    fn context(&self, Parameters(params): Parameters<ContextParams>) -> String {
        let lang = match Lang::from_extension(&params.lang) {
            Some(l) => l,
            None => return format!("error: unknown language '{}'", params.lang),
        };
        let budget_bytes = params.budget.unwrap_or(4000);
        let result = match budget::extract_context(&params.code, lang, &params.query, budget_bytes)
        {
            Ok(r) => r,
            Err(e) => return format!("error: {e}"),
        };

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
        description = "Extract relevant code context from files on disk. Takes file paths, directories, or glob patterns and a natural language query. Returns only the code symbols relevant to the query, within a byte budget. Use this to search a codebase for context without reading all files. Set map=true to get a symbol map for use with apply_edits."
    )]
    fn context_files(&self, Parameters(params): Parameters<ContextFilesParams>) -> String {
        let budget_bytes = params.budget.unwrap_or(4000);
        let want_map = params.map.unwrap_or(false);
        let want_markers = params.markers.unwrap_or(false);

        let result = match budget::context_from_paths(
            &params.paths,
            &params.query,
            budget_bytes,
            params.lang.as_deref(),
            want_markers,
        ) {
            Ok(r) => r,
            Err(e) => return format!("error: {e}"),
        };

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
}

impl ServerHandler for PrepromptServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("preprompt: Token-reducing preprocessor for AI code assistant prompts. Minifies code and extracts relevant context using AST analysis. Can apply edits back to original files via symbol maps.")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = PrepromptServer::new();
    let service = server.serve(transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
