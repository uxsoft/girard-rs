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
}
