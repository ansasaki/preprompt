use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerInfo},
    schemars, tool, tool_router, transport,
};

use preprompt::budget;
use preprompt::detect::Lang;
use preprompt::minify::{self, MinifyOptions};

// --- Tool parameter schemas ---

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MinifyParams {
    #[schemars(description = "Source code to minify")]
    code: String,
    #[schemars(description = "Programming language: py, js, ts, tsx, rs, go")]
    lang: String,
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
        description = "Minify source code using AST-aware comment processing. Compresses docstrings, preserves intent/signal comments, strips license headers and redundant comments."
    )]
    fn minify(&self, Parameters(params): Parameters<MinifyParams>) -> String {
        let lang = match Lang::from_extension(&params.lang) {
            Some(l) => l,
            None => return format!("error: unknown language '{}'", params.lang),
        };
        let opts = MinifyOptions::default();
        match minify::minify(&params.code, lang, &opts) {
            Ok(result) => result.output,
            Err(e) => format!("error: {e}"),
        }
    }

    #[tool(
        description = "Extract only the code relevant to a query, within a byte budget. Uses AST-based symbol extraction with relevance scoring and dependency tracking."
    )]
    fn context(&self, Parameters(params): Parameters<ContextParams>) -> String {
        let lang = match Lang::from_extension(&params.lang) {
            Some(l) => l,
            None => return format!("error: unknown language '{}'", params.lang),
        };
        let budget_bytes = params.budget.unwrap_or(4000);
        match budget::extract_context(&params.code, lang, &params.query, budget_bytes) {
            Ok(result) => result.output,
            Err(e) => format!("error: {e}"),
        }
    }
}

impl ServerHandler for PrepromptServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("preprompt: Token-reducing preprocessor for AI code assistant prompts. Minifies code and extracts relevant context using AST analysis.")
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let server = PrepromptServer::new();
    let service = server.serve(transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
