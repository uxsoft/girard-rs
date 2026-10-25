//! What Girard knows about each harness CLI: where to find it, which
//! providers it reaches and how, and the effort levels it takes.

use std::path::PathBuf;

use crate::{HarnessKind, ProviderKind, Route, WireApi, models::ClaudeFamily};

pub struct HarnessSpec {
    /// The CLI's executable name.
    pub binary: &'static str,
    /// The environment variable that overrides where the CLI is.
    pub env_override: &'static str,
    /// The npm package the CLI is installed from.
    pub npm_package: &'static str,
    /// The provider the CLI signs in to itself.
    pub native: ProviderKind,
    /// The wire format it speaks to Girard's gateway; `None` when it can't
    /// use the gateway. This is all a harness needs to reach every provider
    /// the gateway serves: the gateway translates between formats, so a new
    /// harness (a user-configured CLI, say) only has to name the one it
    /// speaks.
    pub gateway_wire: Option<WireApi>,
    /// The wire format it speaks to an OpenAI-compatible endpoint directly,
    /// without the gateway.
    pub direct_wire: Option<WireApi>,
    /// The effort levels the CLI takes.
    pub effort_levels: &'static [&'static str],
    /// The CLI only takes an effort for models that name a default one.
    pub effort_needs_default: bool,
    /// The model family a new session starts on, when there is one.
    pub preferred_family: Option<ClaudeFamily>,
}

const CLAUDE_CODE: HarnessSpec = HarnessSpec {
    binary: "claude",
    env_override: "GIRARD_CLAUDE_PATH",
    npm_package: "@anthropic-ai/claude-code",
    native: ProviderKind::ClaudeSubscription,
    gateway_wire: Some(WireApi::Messages),
    direct_wire: None,
    effort_levels: &["low", "medium", "high", "xhigh", "max"],
    effort_needs_default: false,
    // The newest Opus.
    preferred_family: Some(ClaudeFamily::Opus),
};

const CODEX: HarnessSpec = HarnessSpec {
    binary: "codex",
    env_override: "GIRARD_CODEX_PATH",
    npm_package: "@openai/codex",
    native: ProviderKind::ChatGpt,
    gateway_wire: Some(WireApi::Responses),
    direct_wire: None,
    effort_levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    effort_needs_default: true,
    preferred_family: None,
};

const COPILOT_CLI: HarnessSpec = HarnessSpec {
    binary: "copilot",
    env_override: "GIRARD_COPILOT_PATH",
    npm_package: "@github/copilot",
    native: ProviderKind::Copilot,
    // Copilot CLI takes one OpenAI-compatible endpoint; the gateway is one,
    // and is the only way it reaches a provider it can't call directly.
    gateway_wire: Some(WireApi::ChatCompletions),
    direct_wire: Some(WireApi::ChatCompletions),
    effort_levels: &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
    effort_needs_default: true,
    preferred_family: None,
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
        }
    }
}

impl HarnessSpec {
    /// Where the CLI is installed, if it is.
    pub fn find(&self) -> Option<PathBuf> {
        crate::tools::find_package_tool(self.binary, self.env_override, Some(self.npm_package))
    }

    /// How to install the CLI.
    pub fn install_hint(&self) -> String {
        format!(
            "Install with `npm i -g {}` (or `mise install` in the Girard repo), or set {}.",
            self.npm_package, self.env_override
        )
    }

    /// How the CLI reaches `provider`'s models, if it can.
    pub fn route(&self, provider: ProviderKind) -> Option<Route> {
        if provider == self.native {
            return Some(Route::Native);
        }
        if provider.serves_directly()
            && let Some(wire) = self.direct_wire
        {
            return Some(Route::Direct(wire));
        }
        if provider.serves_gateway() {
            return self.gateway_wire.map(Route::Gateway);
        }
        None
    }
}

impl ProviderKind {
    /// The gateway can serve the provider's models (it has an HTTP API).
    /// The subscriptions can't: their sign-in belongs to their own CLI, and
    /// their vendors don't allow it to be used from other clients.
    pub fn serves_gateway(self) -> bool {
        matches!(self, Self::Copilot | Self::OpenAiCompatible | Self::Bedrock)
    }

    /// Harnesses can reach the provider's endpoint with its API key.
    pub fn serves_directly(self) -> bool {
        self == Self::OpenAiCompatible
    }
}
