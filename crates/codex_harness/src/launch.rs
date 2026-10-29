use super::*;

pub(super) fn toml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// `-c` overrides adding `servers` to Codex's `mcp_servers`, and the
/// environment carrying their secret values. The overrides end up on the
/// command line, so they only name variables, never values: a stdio server's
/// env is forwarded by name with `env_vars`, an HTTP server's headers are read
/// from `env_http_headers` variables.
pub(super) fn mcp_overrides(servers: &[McpServer]) -> (Vec<String>, Vec<(String, String)>) {
    let mut config = Vec::new();
    let mut env: Vec<(String, String)> = Vec::new();
    for (ix, (server, key)) in servers.iter().zip(unique_keys(servers)).enumerate() {
        let p = format!("mcp_servers.{key}");
        match &server.transport {
            McpTransport::Stdio {
                command,
                args,
                env: vars,
            } => {
                config.push(format!("{p}.command={}", toml_str(command)));
                config.push(format!("{p}.args={}", json!(args)));
                if !vars.is_empty() {
                    let names: Vec<&String> = vars.iter().map(|(name, _)| name).collect();
                    config.push(format!("{p}.env_vars={}", json!(names)));
                }
                for (name, value) in vars {
                    // Codex forwards variables under their own name, so two
                    // servers can't give the same one different values.
                    if env.iter().any(|(n, _)| n == name) {
                        tracing::warn!("MCP env var {name} is set by more than one server");
                    } else {
                        env.push((name.clone(), value.clone()));
                    }
                }
            }
            McpTransport::Http { url, headers } => {
                config.push(format!("{p}.url={}", toml_str(url)));
                if !headers.is_empty() {
                    let table: Vec<String> = headers
                        .iter()
                        .map(|(name, _)| {
                            format!("{} = {}", toml_str(name), toml_str(&secret_var(ix, name)))
                        })
                        .collect();
                    config.push(format!("{p}.env_http_headers={{ {} }}", table.join(", ")));
                }
                env.extend(server.secret_env(ix));
            }
        }
        if let Some(secs) = server.tool_timeout_secs {
            config.push(format!("{p}.tool_timeout_sec={secs}"));
        }
        // Neither the user nor Codex's auto reviewer is asked about them.
        if server.trusted {
            config.push(format!("{p}.default_tools_approval_mode=\"approve\""));
        }
    }
    (config, env)
}

/// Whether effort can change in place. The gateway is told an effort is
/// the user's choice by a header set at launch, so a process started behind
/// it without one restarts to send it.
pub(super) fn sets_effort_in_place(req: &SpawnRequest) -> bool {
    let gateway = matches!(req.binding, Binding::Endpoint { gateway: true, .. });
    !gateway || req.effort.is_some()
}

pub(super) fn command(
    binary: PathBuf,
    req: &SpawnRequest,
) -> Result<(tokio::process::Command, String)> {
    let mut config = Vec::new();
    let mut cmd_env = Vec::new();
    let model_provider = match &req.binding {
        Binding::Native => "openai".to_string(),
        Binding::Endpoint {
            base_url,
            api_key,
            wire,
            provider_name,
            ..
        } => {
            if *wire != WireApi::Responses {
                bail!("Codex only speaks the OpenAI Responses API");
            }
            let p = format!("model_providers.{PROVIDER_ID}");
            config.push(format!("{p}.name={}", toml_str(provider_name)));
            config.push(format!("{p}.base_url={}", toml_str(base_url)));
            config.push(format!("{p}.env_key={}", toml_str(GATEWAY_KEY_ENV)));
            config.push(format!("{p}.wire_api=\"responses\""));
            // Gateway upstreams don't run OpenAI's server-side search; agents
            // search with Girard's `web_search` tool instead.
            config.push("web_search=\"disabled\"".into());
            if req.effort.is_some() {
                config.push(format!(
                    "{p}.http_headers={{{}=\"true\"}}",
                    toml_str(agent_core::gateway_headers::EXPLICIT_EFFORT)
                ));
            }
            cmd_env.push((GATEWAY_KEY_ENV.to_string(), api_key.clone()));
            PROVIDER_ID.to_string()
        }
    };
    let (mcp_config, mcp_env) = mcp_overrides(&req.mcp_servers);
    config.extend(mcp_config);
    cmd_env.extend(mcp_env);
    let mut cmd = account::command(&binary, &config);
    cmd.current_dir(&req.cwd);
    cmd.envs(req.env.iter().cloned())
        .envs(req.tags.iter().cloned())
        .envs(cmd_env);
    Ok((cmd, model_provider))
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    fn request(binding: Binding, effort: Option<&str>) -> SpawnRequest {
        SpawnRequest {
            effort: effort.map(str::to_string),
            default_effort: None,
            cwd: PathBuf::from("."),
            model: None,
            mode: String::new(),
            resume: None,
            binding,
            runtime_dir: PathBuf::from("."),
            env: Vec::new(),
            tags: Vec::new(),
            mcp_servers: Vec::new(),
            read_dirs: Vec::new(),
            container: None,
        }
    }

    fn args_with(binding: Binding, effort: Option<&str>) -> Vec<String> {
        let (cmd, _) = command(PathBuf::from("codex"), &request(binding, effort)).unwrap();
        cmd.as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn args(binding: Binding) -> Vec<String> {
        args_with(binding, None)
    }

    fn gateway() -> Binding {
        Binding::Endpoint {
            base_url: "http://127.0.0.1:1/p/copilot/v1".into(),
            api_key: "key".into(),
            wire: WireApi::Responses,
            small_model: None,
            provider_name: "GitHub Copilot".into(),
            gateway: true,
        }
    }

    #[test]
    fn gateway_effort_is_explicit_and_a_new_one_restarts() {
        let header = |args: &[String]| {
            args.iter()
                .any(|a| a.contains(agent_core::gateway_headers::EXPLICIT_EFFORT))
        };
        assert!(header(&args_with(gateway(), Some("high"))));
        // A model's default stays repairable.
        assert!(!header(&args_with(gateway(), None)));
        assert!(!sets_effort_in_place(&request(gateway(), None)));
        assert!(sets_effort_in_place(&request(gateway(), Some("high"))));
        assert!(sets_effort_in_place(&request(Binding::Native, None)));
    }

    #[test]
    fn gateway_sessions_turn_off_web_search() {
        let behind = args(gateway());
        assert!(behind.iter().any(|a| a == "web_search=\"disabled\""));
        assert!(
            !args(Binding::Native)
                .iter()
                .any(|a| a.starts_with("web_search"))
        );
    }
}
