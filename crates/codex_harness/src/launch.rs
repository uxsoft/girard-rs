use super::*;

pub(super) fn toml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// `-c` overrides adding `servers` to Codex's `mcp_servers`, and the
/// environment carrying their secret values. The overrides end up on the
/// command line, so they only name variables, never values: a stdio server's
/// env is forwarded with `env_vars` and an HTTP server's headers are read from
/// `env_http_headers` variables, each named for its server
/// ([`secret_var`]).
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
                // Codex forwards a variable under the name it has in its own
                // environment, so every server's variables get names of their
                // own there, which a shell renames back as the server starts.
                if let Some(script) = rename_script(ix, vars) {
                    let mut wrapped = vec!["-c".to_string(), script, "sh".into(), command.clone()];
                    wrapped.extend(args.iter().cloned());
                    config.push(format!("{p}.command={}", toml_str(SHELL)));
                    config.push(format!("{p}.args={}", json!(wrapped)));
                    let names: Vec<String> =
                        vars.iter().map(|(name, _)| secret_var(ix, name)).collect();
                    config.push(format!("{p}.env_vars={}", json!(names)));
                    env.extend(server.secret_env(ix));
                } else {
                    config.push(format!("{p}.command={}", toml_str(command)));
                    config.push(format!("{p}.args={}", json!(args)));
                    if !vars.is_empty() {
                        let names: Vec<&String> = vars.iter().map(|(name, _)| name).collect();
                        config.push(format!("{p}.env_vars={}", json!(names)));
                    }
                    for (name, value) in vars {
                        // Forwarded under their own name, two servers can't
                        // give the same variable different values.
                        if env.iter().any(|(n, _)| n == name) {
                            tracing::warn!("MCP env var {name} is set by more than one server");
                        } else {
                            env.push((name.clone(), value.clone()));
                        }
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

/// The shell that renames a stdio server's variables back.
const SHELL: &str = "/bin/sh";

/// A `sh -c` script that sets the variables `vars` of the server at `ix`
/// from their [`secret_var`] copies and runs the server (`"$@"`). `None`
/// without variables, off Unix, or for a name a shell can't set, or two
/// names sharing a copy: those are forwarded under their own names.
fn rename_script(ix: usize, vars: &[(String, String)]) -> Option<String> {
    if vars.is_empty() || !cfg!(unix) {
        return None;
    }
    let mut exports = Vec::new();
    let mut copies: Vec<String> = Vec::new();
    for (name, _) in vars {
        let copy = secret_var(ix, name);
        if !shell_name(name) || copies.contains(&copy) {
            return None;
        }
        exports.push(format!("{name}=\"${copy}\""));
        copies.push(copy);
    }
    let unset: Vec<&String> = copies
        .iter()
        .filter(|copy| !vars.iter().any(|(name, _)| name == *copy))
        .collect();
    let unset = if unset.is_empty() {
        String::new()
    } else {
        format!(
            " unset {};",
            unset
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    Some(format!("export {};{unset} exec \"$@\"", exports.join(" ")))
}

/// Whether `name` is a variable name `sh` can set.
fn shell_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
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
    catalog: Option<&catalog::CatalogFile>,
) -> Result<(tokio::process::Command, String)> {
    // Codex refuses `request_user_input` outside plan mode without this
    // feature, leaving the agent no question tool (as of CLI 0.167, where
    // the feature is still "under development").
    let mut config = vec![
        "features.default_mode_request_user_input=true".to_string(),
        // Codex offers its to-do tool (`update_plan`) only when asked to,
        // whatever the model (as of CLI 0.175).
        "tools.update_plan.enabled=true".to_string(),
    ];
    if let Some(catalog) = catalog {
        let path = toml_str(&catalog.0.to_string_lossy());
        config.push(format!("model_catalog_json={path}"));
    }
    let mut cmd_env = Vec::new();
    let model_provider = match &req.binding {
        Binding::Native => "openai".to_string(),
        Binding::InProcess { .. } => bail!("Codex can't run in process"),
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
    // Since CLI 0.167, `turn/start` and `thread/resume` refuse a thread whose
    // `modelProvider` isn't the global `model_provider` ("This chat uses
    // girard, but your current provider is openai"), which defaults to
    // `openai` and may be another one in the user's config.toml.
    config.push(format!("model_provider={}", toml_str(&model_provider)));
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
            auto_by_girard: false,
            state_dir: std::env::temp_dir(),
            models: Vec::new(),
        }
    }

    fn args_with(binding: Binding, effort: Option<&str>) -> Vec<String> {
        let (cmd, _) = command(PathBuf::from("codex"), &request(binding, effort), None).unwrap();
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

    /// A custom endpoint Girard's gateway doesn't front.
    fn direct_endpoint() -> Binding {
        Binding::Endpoint {
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: "key".into(),
            wire: WireApi::Responses,
            small_model: None,
            provider_name: "Custom".into(),
            gateway: false,
        }
    }

    #[test]
    fn the_global_provider_matches_the_threads() {
        // The driver names the returned provider in `thread/start` and
        // `thread/resume`; CLI 0.167 refuses both unless the global
        // `model_provider` is the same one.
        for (binding, provider) in [
            (gateway(), "girard"),
            (direct_endpoint(), "girard"),
            (Binding::Native, "openai"),
        ] {
            let (cmd, thread_provider) =
                command(PathBuf::from("codex"), &request(binding, None), None).unwrap();
            assert_eq!(thread_provider, provider);
            let args: Vec<String> = cmd
                .as_std()
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            let globals: Vec<&String> = args
                .iter()
                .filter(|a| a.starts_with("model_provider="))
                .collect();
            assert_eq!(globals, [&format!("model_provider=\"{provider}\"")]);
            // An endpoint's provider is defined in the same process.
            assert_eq!(
                args.iter()
                    .any(|a| a.starts_with(&format!("model_providers.{provider}.base_url="))),
                provider == PROVIDER_ID
            );
        }
    }

    #[test]
    fn questions_work_outside_plan_mode() {
        for binding in [Binding::Native, gateway()] {
            assert!(
                args(binding)
                    .iter()
                    .any(|a| a == "features.default_mode_request_user_input=true")
            );
        }
    }

    #[test]
    fn the_to_do_tool_is_on_for_every_provider() {
        for binding in [Binding::Native, gateway(), direct_endpoint()] {
            assert!(
                args(binding)
                    .iter()
                    .any(|a| a == "tools.update_plan.enabled=true")
            );
        }
    }

    #[test]
    fn a_model_codex_does_not_know_comes_with_a_catalog() {
        let dir = super::tests::TestDir::new("launch");
        let mut req = request(gateway(), None);
        req.model = Some("claude-haiku-4.5".into());
        req.runtime_dir = dir.0.clone();
        let (catalog, _) = catalog::prepare(&req, bundled::Bundled::assumed);
        let catalog = catalog.unwrap();
        let (cmd, _) = command(PathBuf::from("codex"), &req, Some(&catalog)).unwrap();
        let path = toml_str(&catalog.0.to_string_lossy());
        let flag = format!("model_catalog_json={path}");
        assert!(cmd.as_std().get_args().any(|a| a == flag.as_str()));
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
