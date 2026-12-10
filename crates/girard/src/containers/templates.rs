//! The Dockerfile a new sandbox starts from: a small Debian with Node, git,
//! ripgrep, the GitHub CLI and mise, and every harness's CLI, so any agent
//! can run in it, use `gh` with the sign-ins Girard copies in, and the Launch
//! button can run the project's `mise run dev` there.

use agent_core::HarnessKind;

pub fn default_dockerfile() -> String {
    // Girard's own harness runs in the app and needs only a shell there.
    let specs: Vec<_> = HarnessKind::ALL
        .iter()
        .map(|h| h.spec())
        .filter(|s| !s.in_process)
        .collect();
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

# Girard copies the accounts `gh` is signed in to on your computer into the
# container; Debian's own gh is too old for more than one account.
RUN mkdir -p -m 755 /etc/apt/keyrings \
 && curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg \
      -o /etc/apt/keyrings/githubcli-archive-keyring.gpg \
 && chmod go+r /etc/apt/keyrings/githubcli-archive-keyring.gpg \
 && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github-cli.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends gh \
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
        assert!(template.contains("https://cli.github.com/packages stable main"));
        assert!(template.contains(" && apt-get install -y --no-install-recommends gh \\\n"));
    }
}
