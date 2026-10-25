//! The Dockerfile a new sandbox starts from: a small Debian with Node, git,
//! ripgrep and mise, and every harness's CLI, so any agent can run in it and
//! the Launch button can run the project's `mise run dev` there.

use agent_core::HarnessKind;

pub fn default_dockerfile() -> String {
    let specs = HarnessKind::ALL.map(|h| h.spec());
    let binaries = specs
        .iter()
        .map(|s| format!("`{}`", s.binary))
        .collect::<Vec<_>>()
        .join(", ");
    let packages: String = specs
        .iter()
        .map(|s| format!("      {} \\\n", s.npm_package))
        .collect();
    format!(
        r#"# A sandbox's image. It needs the CLIs of the harnesses its agents use
# ({binaries}) on its PATH; Girard mounts the session's folder and the
# CLI's sign-in folder.
FROM docker.io/library/node:22-bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git openssh-client procps ripgrep \
 && rm -rf /var/lib/apt/lists/*

# The Launch button runs `mise run dev`.
RUN curl -fsSL https://mise.run | MISE_INSTALL_PATH=/usr/local/bin/mise sh

RUN npm install -g \
{packages} && npm cache clean --force

# Girard updates the CLIs by rebuilding the image.
ENV DISABLE_AUTOUPDATER=1
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn installs_every_harness_cli() {
        let template = default_dockerfile();
        assert!(template.starts_with("# A sandbox's image."));
        assert!(template.contains(
            "RUN npm install -g \\\n      @anthropic-ai/claude-code \\\n      @openai/codex \\\n      \
             @github/copilot \\\n && npm cache clean --force\n"
        ));
        assert!(template.contains("`claude`, `codex`, `copilot`"));
        assert!(template.contains(
            "RUN curl -fsSL https://mise.run | MISE_INSTALL_PATH=/usr/local/bin/mise sh\n"
        ));
    }
}
