use super::*;

pub(super) fn launch_command(
    binary: PathBuf,
    req: &SpawnRequest,
) -> Result<tokio::process::Command> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["--acp", "--stdio"])
        .current_dir(&req.cwd)
        .envs(req.env.iter().cloned());
    // Effort is validated at startup, before ACP session/set_model can run.
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    if let Some(effort) = req.effort.as_ref().or(req.default_effort.as_ref()) {
        cmd.args(["--reasoning-effort", effort]);
    }
    match &req.binding {
        Binding::Native => {}
        Binding::Endpoint {
            base_url,
            api_key,
            wire,
            ..
        } => {
            let wire = match wire {
                WireApi::ChatCompletions => "completions",
                WireApi::Responses => "responses",
                WireApi::Messages => bail!("Copilot CLI can't use an Anthropic endpoint"),
            };
            cmd.env("COPILOT_PROVIDER_BASE_URL", base_url)
                .env("COPILOT_PROVIDER_TYPE", "openai")
                .env("COPILOT_PROVIDER_API_KEY", api_key)
                .env("COPILOT_PROVIDER_WIRE_API", wire);
            if let Some(model) = &req.model {
                cmd.env("COPILOT_MODEL", model);
            }
        }
    }
    Ok(cmd)
}

/// `servers` as ACP `McpServer`s. Values travel over the stdin pipe, so they
/// never reach the command line or disk. HTTP servers are dropped unless the
/// agent says it supports them; their names come second.
pub(super) fn acp_mcp_servers(servers: &[McpServer], http: bool) -> (Vec<Value>, Vec<String>) {
    let pairs = |values: &[(String, String)]| -> Vec<Value> {
        values
            .iter()
            .map(|(name, value)| json!({"name": name, "value": value}))
            .collect()
    };
    let mut dropped = Vec::new();
    let servers = servers
        .iter()
        .zip(unique_keys(servers))
        .filter_map(|(server, name)| match &server.transport {
            McpTransport::Stdio { command, args, env } => Some(json!({
                "name": name,
                "command": command,
                "args": args,
                "env": pairs(env),
            })),
            McpTransport::Http { url, headers } if http => Some(json!({
                "type": "http",
                "name": name,
                "url": url,
                "headers": pairs(headers),
            })),
            McpTransport::Http { .. } => {
                tracing::warn!("Copilot CLI doesn't support HTTP MCP servers; skipping {name}");
                dropped.push(name);
                None
            }
        })
        .collect();
    (servers, dropped)
}
