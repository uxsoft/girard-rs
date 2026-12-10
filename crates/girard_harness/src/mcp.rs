//! MCP servers' tools for the agent. Filled in with the MCP client.

use std::sync::Arc;

use model_gateway::ir;
use serde_json::Value;

use crate::{agent::Ctx, process::CancelToken, tools::ToolOutput};

/// The session's MCP servers.
#[derive(Default)]
pub struct Hub;

impl Hub {
    pub async fn connect(_req: &agent_core::SpawnRequest, _env: &Arc<crate::tools::Env>) -> Self {
        Self
    }

    pub fn tools(&self) -> Vec<ir::Tool> {
        Vec::new()
    }

    pub fn handles(&self, _name: &str) -> bool {
        false
    }

    pub fn instructions(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    pub fn problems(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    pub async fn call(
        &self,
        _ctx: &Arc<Ctx>,
        call: &ir::ToolCall,
        _args: Value,
        _mode: &str,
        _token: &CancelToken,
    ) -> ToolOutput {
        ToolOutput::error(format!("There is no tool named {}.", call.name))
    }
}
