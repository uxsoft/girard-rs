use super::*;

/// The command starting Copilot CLI for `req`, the MCP config file it
/// reads at start-up, which the caller deletes once the session is open,
/// and the folder it logs to, watched for MCP servers that fail.
pub(super) fn launch_command(
    binary: PathBuf,
    req: &SpawnRequest,
) -> Result<(tokio::process::Command, Option<PathBuf>, Option<PathBuf>)> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["--acp", "--stdio"])
        .current_dir(&req.cwd)
        .envs(req.env.iter().cloned())
        .envs(req.tags.iter().cloned());
    if let Some(effort) = req.effort.as_ref().or(req.default_effort.as_ref()) {
        cmd.args(["--reasoning-effort", effort]);
    }
    match &req.binding {
        // Effort is validated at startup against the model given here,
        // before ACP session/set_model can run.
        Binding::Native => {
            if let Some(model) = &req.model {
                cmd.args(["--model", model]);
            }
        }
        Binding::InProcess { .. } => bail!("Copilot CLI can't run in process"),
        Binding::Endpoint {
            base_url,
            api_key,
            wire,
            gateway,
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
            // Not `--model`: with `--reasoning-effort`, that checks the
            // model against Copilot's own catalog, which is empty on a
            // custom endpoint, and refuses every session (CLI 1.0.105).
            // `COPILOT_MODEL` alone selects it, and the effort reaches the
            // endpoint.
            if let Some(model) = &req.model {
                cmd.env("COPILOT_MODEL", model);
            }
            // Tells the gateway the effort is the user's choice, which its
            // repairs must keep. Copilot restarts to change effort.
            if *gateway && req.effort.is_some() {
                cmd.env(
                    "COPILOT_PROVIDER_HEADERS",
                    format!("{}: true", agent_core::gateway_headers::EXPLICIT_EFFORT),
                );
            }
        }
    }
    // Copilot CLI ignores ACP's `mcpServers`; it takes its own config.
    let mcp_path = if req.mcp_servers.is_empty() {
        None
    } else {
        let path = write_private_file(
            &req.runtime_dir,
            "copilot-mcp",
            &mcp_config(&req.mcp_servers),
        )?;
        let mut arg = std::ffi::OsString::from("@");
        arg.push(&path);
        cmd.arg("--additional-mcp-config").arg(arg);
        for key in trusted_keys(&req.mcp_servers) {
            cmd.arg(format!("--allow-tool={key}"));
        }
        Some(path)
    };
    // A container can't write to the runtime folder, so its failures go
    // unreported.
    let log_dir = mcp_path
        .as_ref()
        .filter(|_| req.container.is_none())
        .map(|path| path.with_extension("logs"));
    if let Some(dir) = &log_dir {
        cmd.arg("--log-dir").arg(dir);
    }
    Ok((cmd, mcp_path, log_dir))
}

/// `servers` as Copilot CLI's MCP config, under their [`unique_keys`].
/// Copilot doesn't expand variables in it, so secret values are written out;
/// the file is private and deleted once the session is open. Girard's own
/// servers keep their tools out of tool search, always at hand.
pub(super) fn mcp_config(servers: &[McpServer]) -> Value {
    let map = |values: &[(String, String)]| -> serde_json::Map<String, Value> {
        values
            .iter()
            .map(|(name, value)| (name.clone(), value.clone().into()))
            .collect()
    };
    let entries: serde_json::Map<String, Value> = servers
        .iter()
        .zip(unique_keys(servers))
        .map(|(server, key)| {
            let mut entry = match &server.transport {
                McpTransport::Stdio { command, args, env } => json!({
                    "type": "stdio",
                    "command": command,
                    "args": args,
                    "env": map(env),
                    "tools": ["*"],
                }),
                McpTransport::Http { url, headers } => json!({
                    "type": "http",
                    "url": url,
                    "headers": map(headers),
                    "tools": ["*"],
                }),
            };
            if let Some(secs) = server.tool_timeout_secs {
                entry["timeout"] = json!(secs.saturating_mul(1000));
            }
            if server.trusted {
                entry["deferTools"] = json!("never");
            }
            (key, entry)
        })
        .collect();
    json!({ "mcpServers": entries })
}

/// The keys of Girard's own servers among `servers`, whose tools run
/// without asking.
fn trusted_keys(servers: &[McpServer]) -> Vec<String> {
    servers
        .iter()
        .zip(unique_keys(servers))
        .filter(|(server, _)| server.trusted)
        .map(|(_, key)| key)
        .collect()
}
