//! The Dockerfile a new container agent starts from: a small Debian with
//! Node, git and ripgrep, and the agent's harness CLI.

use agent_core::HarnessKind;

pub fn default_dockerfile(harness: HarnessKind) -> String {
    let spec = harness.spec();
    format!(
        r#"# The image {name} runs in. It must have `{binary}` on its PATH;
# Wisp mounts the session's folder and the CLI's sign-in folder.
FROM docker.io/library/node:22-bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git openssh-client procps ripgrep \
 && rm -rf /var/lib/apt/lists/*

RUN npm install -g {package} && npm cache clean --force

# Wisp updates the CLI by rebuilding the image.
ENV DISABLE_AUTOUPDATER=1
"#,
        name = harness.label(),
        binary = spec.binary,
        package = spec.npm_package,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn installs_the_harness_cli() {
        let claude = default_dockerfile(HarnessKind::ClaudeCode);
        assert!(claude.contains("npm install -g @anthropic-ai/claude-code"));
        assert!(claude.starts_with("# The image Claude Code runs in"));
        assert!(default_dockerfile(HarnessKind::Codex).contains("@openai/codex"));
        assert!(default_dockerfile(HarnessKind::CopilotCli).contains("@github/copilot"));
    }
}
