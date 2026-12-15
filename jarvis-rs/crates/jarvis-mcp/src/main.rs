//! jarvis-mcp — JARVIS MCP server over stdio (rmcp).
//! Exposes the Rust fast-plan + PC executor as MCP tools:
//!   jarvis_run      — natural-language command → plan → execute
//!   jarvis_plan     — dry-run: show planned ops
//!   jarvis_execute  — raw op JSON → execute
//!   jarvis_status   — CLI backend availability

use jarvis_core::exec::PcExecutor;
use jarvis_core::op::Op;
use jarvis_core::plan;
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Content, ErrorData as McpError, ServerInfo};
use rmcp::schemars::JsonSchema;
use rmcp::{tool, tool_handler, tool_router, ServerHandler, ServiceExt};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Mutex;

#[derive(Clone)]
struct JarvisMcp {
    executor: std::sync::Arc<Mutex<PcExecutor>>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct RunParams {
    /// Natural-language command, e.g. "open notepad" or "search my meetings for budget".
    command: String,
}

#[derive(Deserialize, JsonSchema)]
struct PlanParams {
    command: String,
}

#[derive(Deserialize, JsonSchema)]
struct ExecuteParams {
    /// Raw op object — same shape as IntentResult.data plus safety_level.
    op: Value,
}

#[tool_router]
impl JarvisMcp {
    fn new() -> Self {
        Self {
            executor: std::sync::Arc::new(Mutex::new(PcExecutor::new())),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Run a natural-language JARVIS command: plan it, then execute every step. Returns per-step results."
    )]
    async fn jarvis_run(&self, params: Parameters<RunParams>) -> Result<CallToolResult, McpError> {
        let ops = plan(&params.0.command);
        if ops.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(
                "No deterministic plan — this command needs the LLM planner (not ported to Rust yet).".to_string(),
            )]));
        }
        let exec = self.executor.lock().unwrap();
        let mut lines = Vec::new();
        let mut all_ok = true;
        for op in &ops {
            let (ok, msg) = exec.execute(op);
            all_ok &= ok;
            lines.push(format!("{}: {}", if ok { "OK" } else { "FAIL" }, msg));
        }
        let mut text = lines.join("\n");
        text.push_str(&format!(
            "\n\nplanned_ops: {}",
            serde_json::to_string(&ops).unwrap_or_default()
        ));
        let mut res = CallToolResult::success(vec![Content::text(text)]);
        if !all_ok {
            res.is_error = Some(true);
        }
        Ok(res)
    }

    #[tool(
        description = "Dry-run: return the ops JARVIS would execute for a command, without executing them."
    )]
    async fn jarvis_plan(
        &self,
        params: Parameters<PlanParams>,
    ) -> Result<CallToolResult, McpError> {
        let ops = plan(&params.0.command);
        if ops.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(
                "No deterministic plan — needs the LLM planner.".to_string(),
            )]));
        }
        Ok(CallToolResult::success(vec![Content::text(
            serde_json::to_string_pretty(&ops).unwrap_or_default(),
        )]))
    }

    #[tool(description = "Execute a raw JARVIS op object (operation + params + safety_level).")]
    async fn jarvis_execute(
        &self,
        params: Parameters<ExecuteParams>,
    ) -> Result<CallToolResult, McpError> {
        let mut map = params.0.op.as_object().cloned().unwrap_or_default();
        map.entry("safety_level".to_string())
            .or_insert_with(|| Value::String("confirm".into()));
        let op = Op::pc(map);
        let exec = self.executor.lock().unwrap();
        let (ok, msg) = exec.execute(&op);
        let mut res = CallToolResult::success(vec![Content::text(format!(
            "{}: {}",
            if ok { "OK" } else { "FAIL" },
            msg
        ))]);
        if !ok {
            res.is_error = Some(true);
        }
        Ok(res)
    }

    #[tool(
        description = "Check JARVIS CLI backend availability (agent-desktop, opencli, agent-reach, hex)."
    )]
    async fn jarvis_status(&self) -> Result<CallToolResult, McpError> {
        let exec = self.executor.lock().unwrap();
        let op = Op::pc(serde_json::Map::from_iter([(
            "operation".to_string(),
            Value::String("desktop_status".into()),
        )]));
        let (ok, msg) = exec.execute(&op);
        Ok(CallToolResult::success(vec![Content::text(format!(
            "agent-desktop: {}\n\n{}",
            if ok { "available" } else { "unavailable" },
            msg
        ))]))
    }
}

#[tool_handler]
impl ServerHandler for JarvisMcp {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            protocol_version: Default::default(),
            capabilities: Default::default(),
            server_info: rmcp::model::Implementation {
                name: "jarvis-mcp".into(),
                title: None,
                version: env!("CARGO_PKG_VERSION").into(),
                icons: None,
                website_url: None,
            },
            instructions: Some(
                "JARVIS Rust assistant — natural-language PC/browser/media commands.".into(),
            ),
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let service = JarvisMcp::new().serve(rmcp::transport::io::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
