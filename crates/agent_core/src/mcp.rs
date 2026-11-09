//! MCP servers handed to a harness at launch.
//!
//! Env var and header values are secrets. Harnesses must pass them through
//! the process environment ([`McpServer::secret_env`]) or stdin, never on the
//! command line or in a file.

/// An MCP server, with its secret values resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct McpServer {
    pub name: String,
    pub transport: McpTransport,
    /// How long the harness should wait for one tool call, when longer than
    /// its default: some tools wait for the user to answer.
    pub tool_timeout_secs: Option<u64>,
    /// Girard's own servers, and those the user trusts: harnesses run their
    /// tools without asking for permission, in every mode.
    pub trusted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum McpTransport {
    /// A local process speaking MCP over stdio.
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    /// A remote server over streamable HTTP.
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

impl McpServer {
    /// The server's name as a config key: lowercase letters, digits, `-`, `_`.
    pub fn key(&self) -> String {
        let key: String = self
            .name
            .trim()
            .chars()
            .map(|c| match c {
                'a'..='z' | '0'..='9' | '-' | '_' => c,
                'A'..='Z' => c.to_ascii_lowercase(),
                _ => '_',
            })
            .collect();
        if key.is_empty() { "mcp".into() } else { key }
    }

    /// The env vars or headers whose values are secret.
    pub fn values(&self) -> &[(String, String)] {
        match &self.transport {
            McpTransport::Stdio { env, .. } => env,
            McpTransport::Http { headers, .. } => headers,
        }
    }

    /// `(placeholder variable, value)` for each secret value of the server
    /// at position `ix`, to set in the harness process's environment.
    pub fn secret_env(&self, ix: usize) -> Vec<(String, String)> {
        self.values()
            .iter()
            .map(|(name, value)| (secret_var(ix, name), value.clone()))
            .collect()
    }
}

/// The environment variable carrying value `name` of the server at `ix`.
pub fn secret_var(ix: usize, name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("GIRARD_MCP_{ix}_{name}")
}

/// Disambiguates servers whose [`McpServer::key`]s collide.
pub fn unique_keys(servers: &[McpServer]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for s in servers {
        let base = s.key();
        let mut key = base.clone();
        let mut n = 2;
        while keys.contains(&key) {
            key = format!("{base}-{n}");
            n += 1;
        }
        keys.push(key);
    }
    keys
}

/// The stdio servers among `servers` whose command can't be found, by
/// [`unique_keys`], and why, for harnesses that say nothing about such a
/// server ([`crate::HarnessSpec::reports_missing_mcp_commands`]). It looks
/// at the file system: run it off the UI thread. A command is looked up on
/// the server's own `PATH`, else the harness's (`env`), else this
/// process's, and a relative path against `cwd`.
pub fn missing_commands(
    servers: &[McpServer],
    env: &[(String, String)],
    cwd: &std::path::Path,
) -> Vec<(String, String)> {
    let path_in = |vars: &[(String, String)]| {
        vars.iter()
            .rev()
            .find(|(name, _)| name == "PATH")
            .map(|(_, value)| std::ffi::OsString::from(value))
    };
    let harness_path = path_in(env).or_else(|| std::env::var_os("PATH"));
    servers
        .iter()
        .zip(unique_keys(servers))
        .filter_map(|(server, key)| {
            let McpTransport::Stdio {
                command, env: own, ..
            } = &server.transport
            else {
                return None;
            };
            // As the harness will run it: a stray space is part of the name.
            let why = if command.trim().is_empty() {
                "it has no command".to_string()
            } else if which::which_in(command, path_in(own).or(harness_path.clone()), cwd).is_ok() {
                return None;
            } else if command.contains(['/', '\\']) {
                format!("`{command}` doesn't exist or isn't executable")
            } else {
                format!("`{command}` isn't on PATH")
            };
            Some((key, why))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_secret_vars_and_keys() {
        assert_eq!(secret_var(0, "GITHUB_TOKEN"), "GIRARD_MCP_0_GITHUB_TOKEN");
        assert_eq!(secret_var(2, "X-Api-Key"), "GIRARD_MCP_2_X_API_KEY");
        let s = |name: &str| McpServer {
            name: name.into(),
            transport: McpTransport::Http {
                url: "https://x".into(),
                headers: vec![],
            },
            tool_timeout_secs: None,
            trusted: false,
        };
        assert_eq!(s("My Server!").key(), "my_server_");
        assert_eq!(
            unique_keys(&[s("Docs"), s("docs"), s("x")]),
            ["docs", "docs-2", "x"]
        );
    }

    #[test]
    fn finds_stdio_commands_that_dont_resolve() {
        let stdio = |name: &str, command: &str, env: Vec<(String, String)>| McpServer {
            name: name.into(),
            transport: McpTransport::Stdio {
                command: command.into(),
                args: vec![],
                env,
            },
            tool_timeout_secs: None,
            trusted: false,
        };
        let http = McpServer {
            name: "remote".into(),
            transport: McpTransport::Http {
                url: "https://x".into(),
                headers: vec![],
            },
            tool_timeout_secs: None,
            trusted: false,
        };
        let dir = std::env::temp_dir().join(format!("girard-mcp-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty_path = vec![("PATH".to_string(), dir.display().to_string())];
        let servers = [
            stdio("gone", "/nonexistent/live-mcp-server", vec![]),
            stdio("shell", "sh", vec![]),
            stdio("nameless", "girard-no-such-command", vec![]),
            stdio("blank", " ", vec![]),
            stdio("spaced", "sh ", vec![]),
            // The server's own PATH has no `sh`.
            stdio("own-path", "sh", empty_path.clone()),
            http,
        ];
        let missing = missing_commands(&servers, &[], &dir);
        assert_eq!(
            missing,
            [
                (
                    "gone".to_string(),
                    "`/nonexistent/live-mcp-server` doesn't exist or isn't executable".to_string()
                ),
                (
                    "nameless".to_string(),
                    "`girard-no-such-command` isn't on PATH".to_string()
                ),
                ("blank".to_string(), "it has no command".to_string()),
                ("spaced".to_string(), "`sh ` isn't on PATH".to_string()),
                ("own-path".to_string(), "`sh` isn't on PATH".to_string()),
            ]
        );
        // The harness's PATH replaces this process's.
        let missing = missing_commands(&servers[1..2], &empty_path, &dir);
        assert_eq!(
            missing,
            [("shell".to_string(), "`sh` isn't on PATH".to_string())]
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
