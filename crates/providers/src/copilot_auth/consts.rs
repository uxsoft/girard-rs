/// OAuth app client id used by the official Copilot editor integrations.
pub const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
pub const OAUTH_SCOPE: &str = "read:user";

pub const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
pub const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
pub const COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
pub const GITHUB_USER_URL: &str = "https://api.github.com/user";
/// Plan and quota snapshots (premium requests, chat, completions).
pub const COPILOT_USER_URL: &str = "https://api.github.com/copilot_internal/user";
pub const DEFAULT_API_BASE: &str = "https://api.githubcopilot.com";

pub const EDITOR_VERSION: &str = "vscode/1.104.0";
pub const EDITOR_PLUGIN_VERSION: &str = "copilot-chat/0.31.0";
pub const USER_AGENT: &str = "GitHubCopilotChat/0.31.0";
pub const INTEGRATION_ID: &str = "vscode-chat";
pub const API_VERSION: &str = "2025-05-01";

/// Headers every request to the Copilot API (`api*.githubcopilot.com`) needs.
pub fn copilot_api_headers(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {token}")),
        ("copilot-integration-id", INTEGRATION_ID.into()),
        ("editor-version", EDITOR_VERSION.into()),
        ("editor-plugin-version", EDITOR_PLUGIN_VERSION.into()),
        ("user-agent", USER_AGENT.into()),
        ("x-github-api-version", API_VERSION.into()),
    ]
}
