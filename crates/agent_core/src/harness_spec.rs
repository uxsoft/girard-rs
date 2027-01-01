//! What Girard knows about each harness CLI: where to find it, which
//! providers it reaches and how, and the effort levels it takes.

use std::path::{Path, PathBuf};

use crate::{HarnessKind, ProviderKind, Route, WireApi, models::ClaudeFamily};

pub struct HarnessSpec {
    /// The CLI's executable name.
    pub binary: &'static str,
    /// The environment variable that overrides where the CLI is.
    pub env_override: &'static str,
    /// The npm package the CLI is installed from.
    pub npm_package: &'static str,
    /// The provider the CLI signs in to itself, if any.
    pub native: Option<ProviderKind>,
    /// The harness runs inside Girard: there's no CLI to find, and it
    /// reaches every provider the gateway serves in process.
    pub in_process: bool,
    /// The wire format it speaks to Girard's gateway; `None` when it can't
    /// use the gateway. This is all a harness needs to reach every provider
    /// the gateway serves: the gateway translates between formats, so a new
    /// harness (a user-configured CLI, say) only has to name the one it
    /// speaks.
    pub gateway_wire: Option<WireApi>,
    /// The effort levels the CLI takes.
    pub effort_levels: &'static [&'static str],
    /// The CLI only takes an effort for models that name a default one.
    pub effort_needs_default: bool,
    /// The model family a new session starts on, when there is one.
    pub preferred_family: Option<ClaudeFamily>,
    /// The environment variable that moves the CLI's config folder.
    pub config_env: &'static str,
    /// The config folder in the home folder, when [`Self::config_env`]
    /// isn't set.
    pub config_default: &'static str,
    /// The CLI reports a stdio MCP server whose command doesn't exist;
    /// otherwise Girard checks for it ([`crate::missing_commands`]).
    pub reports_missing_mcp_commands: bool,
    /// The agent proposes its plan as an `ExitPlanMode` permission request;
    /// otherwise Girard turns a plan in the reply into a plan card.
    pub proposes_plans: bool,
    /// The agent reads the message of a denial
    /// ([`crate::PermissionDecision::Deny`]); otherwise Girard sends it
    /// separately.
    pub denial_carries_text: bool,
    /// The agent asks the user questions through a tool of its own (an
    /// `AskUserQuestion` permission request); otherwise sessions get
    /// Girard's `ask_user` tool.
    pub asks_questions: bool,
}

/// Claude Code's switches to Bedrock, Vertex and Foundry, which Girard
/// turns off so a global setup can't take over its own sign-in or endpoint.
pub const CLAUDE_PROVIDER_FLAGS: [&str; 3] = [
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

const CLAUDE_CODE: HarnessSpec = HarnessSpec {
    binary: "claude",
    env_override: "GIRARD_CLAUDE_PATH",
    npm_package: "@anthropic-ai/claude-code",
    native: Some(ProviderKind::ClaudeSubscription),
    in_process: false,
    gateway_wire: Some(WireApi::Messages),
    effort_levels: &["low", "medium", "high", "xhigh", "max"],
    effort_needs_default: false,
    // The newest Opus.
    preferred_family: Some(ClaudeFamily::Opus),
    config_env: "CLAUDE_CONFIG_DIR",
    config_default: ".claude",
    // In `system/init`'s `mcp_servers`.
    reports_missing_mcp_commands: true,
    proposes_plans: true,
    denial_carries_text: true,
    asks_questions: true,
};

const CODEX: HarnessSpec = HarnessSpec {
    binary: "codex",
    env_override: "GIRARD_CODEX_PATH",
    npm_package: "@openai/codex",
    native: Some(ProviderKind::ChatGpt),
    in_process: false,
    gateway_wire: Some(WireApi::Responses),
    effort_levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    effort_needs_default: true,
    preferred_family: None,
    config_env: "CODEX_HOME",
    config_default: ".codex",
    // In its MCP startup status.
    reports_missing_mcp_commands: true,
    proposes_plans: true,
    denial_carries_text: false,
    asks_questions: true,
};

const COPILOT_CLI: HarnessSpec = HarnessSpec {
    binary: "copilot",
    env_override: "GIRARD_COPILOT_PATH",
    npm_package: "@github/copilot",
    native: Some(ProviderKind::Copilot),
    in_process: false,
    // Copilot CLI takes one OpenAI-compatible endpoint: the gateway.
    gateway_wire: Some(WireApi::ChatCompletions),
    effort_levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    effort_needs_default: true,
    preferred_family: None,
    config_env: "COPILOT_HOME",
    config_default: ".copilot",
    // Not even in its log (CLI 1.0.105).
    reports_missing_mcp_commands: false,
    // ACP has no plan proposal (as of Copilot CLI 1.0.104).
    proposes_plans: false,
    denial_carries_text: false,
    // ACP has no question request (as of Copilot CLI 1.0.105).
    asks_questions: false,
};

const GIRARD: HarnessSpec = HarnessSpec {
    binary: "",
    env_override: "",
    npm_package: "",
    native: None,
    in_process: true,
    gateway_wire: None,
    effort_levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    effort_needs_default: false,
    preferred_family: Some(ClaudeFamily::Opus),
    config_env: "GIRARD_DATA_DIR",
    config_default: ".girard",
    // In `Init.mcp_problems`.
    reports_missing_mcp_commands: true,
    proposes_plans: true,
    denial_carries_text: true,
    asks_questions: true,
};

impl HarnessKind {
    /// Where the CLI is installed, or how to install it.
    pub fn locate(self) -> anyhow::Result<PathBuf> {
        let spec = self.spec();
        spec.find()
            .ok_or_else(|| anyhow::anyhow!("{} not found. {}", self.label(), spec.install_hint()))
    }

    pub fn spec(self) -> &'static HarnessSpec {
        match self {
            Self::ClaudeCode => &CLAUDE_CODE,
            Self::Codex => &CODEX,
            Self::CopilotCli => &COPILOT_CLI,
            Self::Girard => &GIRARD,
        }
    }
}

impl HarnessSpec {
    /// Where the CLI is installed, if it is.
    pub fn find(&self) -> Option<PathBuf> {
        if self.in_process {
            // Always there: it is part of the app.
            return std::env::current_exe().ok();
        }
        crate::tools::find_package_tool(self.binary, self.env_override, Some(self.npm_package))
    }

    /// The folder the CLI keeps its sign-in and conversations in, for the
    /// user whose home folder is `home` and whose environment `var` reads.
    /// An empty variable counts as unset.
    pub fn config_dir_in(&self, home: &Path, var: impl Fn(&str) -> Option<String>) -> PathBuf {
        var(self.config_env)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(self.config_default))
    }

    /// [`Self::config_dir_in`] for this process; `None` without a home
    /// folder.
    pub fn config_dir(&self) -> Option<PathBuf> {
        match std::env::var_os(self.config_env).filter(|dir| !dir.is_empty()) {
            Some(dir) => Some(dir.into()),
            None => std::env::home_dir().map(|home| home.join(self.config_default)),
        }
    }

    /// How to install the CLI.
    pub fn install_hint(&self) -> String {
        if self.in_process {
            return "It runs inside Girard.".into();
        }
        format!(
            "Install with `npm i -g {}` (or `mise install` in the Girard repo), or set {}.",
            self.npm_package, self.env_override
        )
    }

    /// How the CLI reaches `provider`'s models, if it can.
    pub fn route(&self, provider: ProviderKind) -> Option<Route> {
        if Some(provider) == self.native {
            return Some(Route::Native);
        }
        if self.in_process {
            return provider.serves_gateway().then_some(Route::InProcess);
        }
        if provider.serves_gateway() {
            return self.gateway_wire.map(Route::Gateway);
        }
        None
    }
}

impl ProviderKind {
    /// The gateway can serve the provider's models (it has an HTTP API).
    /// The Claude and ChatGPT subscriptions can't: their sign-in belongs to
    /// their own CLI, and their vendors don't allow it to be used from other
    /// clients.
    pub fn serves_gateway(self) -> bool {
        matches!(
            self,
            Self::Copilot
                | Self::Grok
                | Self::OpenAiCompatible
                | Self::Bedrock
                | Self::Ollama
                | Self::AnthropicApi
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_dir_follows_its_variable_unless_empty() {
        let home = Path::new("/home/me");
        let spec = HarnessKind::ClaudeCode.spec();
        let set = |value: &'static str| {
            move |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| value.to_string())
        };
        assert_eq!(spec.config_dir_in(home, set("/cfg")), Path::new("/cfg"));
        assert_eq!(spec.config_dir_in(home, set("")), home.join(".claude"));
        assert_eq!(
            HarnessKind::Codex.spec().config_dir_in(home, |_| None),
            home.join(".codex")
        );
    }
}
