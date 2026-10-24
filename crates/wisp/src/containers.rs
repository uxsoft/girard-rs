//! Agents isolated in podman containers. An agent in a
//! [sandbox](crate::sandboxes) runs from the sandbox's image, which its
//! Dockerfile builds with the harness CLIs; Wisp builds it ahead of time
//! ([`images`]) and runs each session in a container of its own
//! ([`sessions`]): the harness, the session's terminal and its ticket's
//! worktree scripts. Agents share a sandbox's image, never a container. The container sees the session's folder and the
//! harness's config folder, not the rest of the home folder, and shares the
//! host network so Wisp's local servers stay reachable.

pub mod images;
pub mod sessions;
pub mod templates;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// What isolates a sandbox's containers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerRuntime {
    /// A rootless container (crun): fastest to start.
    #[default]
    Container,
    /// A light virtual machine (libkrun, `--runtime krun`): its own kernel.
    MicroVm,
}

impl ContainerRuntime {
    pub fn label(self) -> &'static str {
        match self {
            Self::Container => "Container",
            Self::MicroVm => "MicroVM",
        }
    }

    /// `podman run` arguments choosing the runtime.
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Container => &[],
            Self::MicroVm => &["--runtime", "krun"],
        }
    }
}

/// Labels Wisp's images and containers carry. Containers carry the agent
/// label; so did the images of older versions, built per agent.
pub const AGENT_LABEL: &str = "dev.uxsoft.wisp.agent";
pub const SANDBOX_LABEL: &str = "dev.uxsoft.wisp.sandbox";
pub const HASH_LABEL: &str = "dev.uxsoft.wisp.hash";
pub const SESSION_LABEL: &str = "dev.uxsoft.wisp.session";

/// Whether this platform can run containers at all.
pub const SUPPORTED: bool = cfg!(unix);

/// Why containers can't run here, when they can't.
pub fn unsupported_reason() -> Option<&'static str> {
    (!SUPPORTED).then_some("Containers need Linux or macOS.")
}

pub fn podman_path() -> Option<PathBuf> {
    if !SUPPORTED {
        return None;
    }
    // Tests use podman only when asked to (`WISP_TEST_PODMAN=1`).
    if cfg!(test) && std::env::var_os("WISP_TEST_PODMAN").is_none() {
        return None;
    }
    agent_core::find_tool("podman", "WISP_PODMAN_PATH")
}

/// Whether podman can run MicroVMs: crun-krun installs `krun`.
pub fn krun_available() -> bool {
    agent_core::find_tool("krun", "WISP_KRUN_PATH").is_some()
}

/// The first 16 hex digits of the Dockerfile's SHA-256.
pub fn dockerfile_hash(dockerfile: &str) -> String {
    let digest = Sha256::digest(dockerfile.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The repository of sandbox `sandbox_id`'s images.
pub fn image_repository(sandbox_id: &str) -> String {
    format!("localhost/wisp-sandbox-{sandbox_id}")
}

/// The image built from `dockerfile` for sandbox `sandbox_id`: named by its
/// content, so editing the Dockerfile back finds the earlier build.
pub fn image_tag(sandbox_id: &str, dockerfile: &str) -> String {
    format!(
        "{}:{}",
        image_repository(sandbox_id),
        dockerfile_hash(dockerfile)
    )
}

/// A blocking `podman` call's output; fails with its stderr.
pub fn podman_output(podman: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new(podman)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Running {}", podman.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "podman {} failed: {}",
            args.first().copied().unwrap_or_default(),
            stderr.trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A host path bound into a container at the same path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub path: PathBuf,
    pub read_only: bool,
}

impl Mount {
    fn rw(path: PathBuf) -> Self {
        Self {
            path,
            read_only: false,
        }
    }

    fn ro(path: PathBuf) -> Self {
        Self {
            path,
            read_only: true,
        }
    }

    fn arg(&self) -> String {
        let path = self.path.display();
        if self.read_only {
            format!("{path}:{path}:ro")
        } else {
            format!("{path}:{path}")
        }
    }
}

/// The folder a harness keeps its sign-in and conversations in, and the
/// variable that points the CLI at it.
pub fn harness_config_dir(
    harness: HarnessKind,
    home: &Path,
    var: impl Fn(&str) -> Option<String>,
) -> (PathBuf, Option<&'static str>) {
    let (name, default) = match harness {
        HarnessKind::ClaudeCode => ("CLAUDE_CONFIG_DIR", ".claude"),
        HarnessKind::Codex => ("CODEX_HOME", ".codex"),
        HarnessKind::CopilotCli => ("COPILOT_HOME", ".copilot"),
    };
    let dir = var(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(default));
    // Claude Code keeps `.claude.json` in its config folder only when told
    // where that is; next to it in the home folder it would be a single
    // file mount, which its atomic saves can't replace.
    let pointed = matches!(harness, HarnessKind::ClaudeCode | HarnessKind::Codex).then_some(name);
    (dir, pointed)
}

/// Everything a session container needs to start.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerSpec {
    /// The agent, whose home volume the container mounts.
    pub agent_id: String,
    /// The sandbox, whose image the container runs.
    pub sandbox_id: String,
    pub sandbox_name: String,
    pub dockerfile: String,
    pub runtime: ContainerRuntime,
    pub harness: HarnessKind,
    pub session_id: String,
    pub cwd: PathBuf,
}

impl ContainerSpec {
    pub fn image(&self) -> String {
        image_tag(&self.sandbox_id, &self.dockerfile)
    }

    pub fn hash(&self) -> String {
        dockerfile_hash(&self.dockerfile)
    }

    /// The session's container name.
    pub fn name(&self) -> String {
        container_name(&self.session_id)
    }
}

pub fn container_name(session_id: &str) -> String {
    format!("wisp-{session_id}")
}

/// The per-agent volume that is the container's home folder, so caches
/// outlive a container. Agents sharing a sandbox don't share it.
pub fn home_volume(agent_id: &str) -> String {
    format!("wisp-home-{agent_id}")
}

/// What a session container mounts: its folder, the git folder of the
/// checkout it is a worktree of, Wisp's per-process files and saved images
/// (read-only), the user's git config (read-only) and the harness's config
/// folder.
pub fn mounts(
    spec: &ContainerSpec,
    home: &Path,
    git_common_dir: Option<&Path>,
    harness_dir: &Path,
) -> Vec<Mount> {
    let mut mounts = vec![Mount::rw(spec.cwd.clone())];
    if let Some(git) = git_common_dir
        && !git.starts_with(&spec.cwd)
    {
        mounts.push(Mount::rw(git.to_path_buf()));
    }
    mounts.push(Mount::ro(crate::store::runtime_dir()));
    mounts.push(Mount::ro(crate::store::images_dir()));
    for config in [home.join(".gitconfig"), home.join(".config/git")] {
        if config.exists() {
            mounts.push(Mount::ro(config));
        }
    }
    mounts.push(Mount::rw(harness_dir.to_path_buf()));
    mounts
}

/// `podman run` arguments starting `spec`'s container, idle until
/// commands are run in it.
pub fn run_args(
    spec: &ContainerSpec,
    home: &Path,
    mounts: &[Mount],
    env: &[(String, String)],
) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "-d",
        "--name",
        &spec.name(),
        "--label",
        &format!("{SESSION_LABEL}={}", spec.session_id),
        "--label",
        &format!("{AGENT_LABEL}={}", spec.agent_id),
        "--label",
        &format!("{SANDBOX_LABEL}={}", spec.sandbox_id),
        "--label",
        &format!("{HASH_LABEL}={}", spec.hash()),
        "--userns=keep-id",
        "--network=host",
        "--init",
    ]
    .map(String::from)
    .into();
    args.extend(spec.runtime.args().iter().map(|a| a.to_string()));
    args.extend([
        "-e".into(),
        format!("HOME={}", home.display()),
        "-v".into(),
        format!("{}:{}", home_volume(&spec.agent_id), home.display()),
    ]);
    for (key, value) in env {
        args.extend(["-e".into(), format!("{key}={value}")]);
    }
    for mount in mounts {
        args.extend(["-v".into(), mount.arg()]);
    }
    args.extend([
        "-w".into(),
        spec.cwd.display().to_string(),
        "--entrypoint".into(),
        "sleep".into(),
        spec.image(),
        "infinity".into(),
    ]);
    args
}

#[cfg(test)]
mod tests;
