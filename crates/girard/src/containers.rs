//! Agents isolated in podman containers. An agent in a
//! [sandbox](crate::sandboxes) runs from the sandbox's image, which its
//! Dockerfile builds with the harness CLIs; Girard builds it ahead of time
//! ([`images`]) and runs each session in a container of its own
//! ([`sessions`]): the harness, the session's terminal and its ticket's
//! worktree scripts. Agents share a sandbox's image, never a container. The container sees the session's folder and the
//! harness's config folder, not the rest of the home folder, and shares the
//! host network so Girard's local servers stay reachable.

pub mod images;
pub mod sessions;
pub mod templates;

use std::path::{Path, PathBuf};
use std::process::Stdio;

use agent_core::HarnessKind;
use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// How a sandbox's containers run.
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

    /// A short name, for container fingerprints.
    pub fn id(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::MicroVm => "microvm",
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

/// Labels Girard's images and containers carry. Containers carry the agent
/// label; so did the images of older versions, built per agent.
pub const AGENT_LABEL: &str = "dev.uxsoft.girard.agent";
pub const SANDBOX_LABEL: &str = "dev.uxsoft.girard.sandbox";
pub const SESSION_LABEL: &str = "dev.uxsoft.girard.session";
/// A container's [`ContainerSpec::fingerprint`]: its image, mounts, harness,
/// runtime and agent.
pub const FINGERPRINT_LABEL: &str = "dev.uxsoft.girard.fingerprint";
/// The global skills a container mounts, by name, comma-separated.
pub const SKILLS_LABEL: &str = "dev.uxsoft.girard.skills";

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
    // Tests use podman only when asked to (`GIRARD_TEST_PODMAN=1`).
    if cfg!(test) && std::env::var_os("GIRARD_TEST_PODMAN").is_none() {
        return None;
    }
    agent_core::find_tool("podman", "GIRARD_PODMAN_PATH")
}

/// Whether podman can run MicroVMs: crun-krun installs `krun`.
pub fn krun_available() -> bool {
    agent_core::find_tool("krun", "GIRARD_KRUN_PATH").is_some()
}

/// The first 16 hex digits of the Dockerfile's SHA-256.
pub fn dockerfile_hash(dockerfile: &str) -> String {
    let digest = Sha256::digest(dockerfile.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The repository of sandbox `sandbox_id`'s images.
pub fn image_repository(sandbox_id: &str) -> String {
    format!("localhost/girard-sandbox-{sandbox_id}")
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

/// What a session container can mount, in the order settings list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountKind {
    /// The session's folder, where the container works.
    Session,
    /// The git folder of the checkout a worktree session belongs to.
    Git,
    /// Girard's per-process files: harness settings and the gateway secret.
    Runtime,
    /// Images Girard saved for the model to see, and the files attached to
    /// tickets.
    Images,
    /// The global skills the agent may use, one folder each.
    Skills,
    /// The user's git config.
    GitConfig,
    /// The harness's sign-in and conversations folder.
    Harness,
    /// Copies of the accounts the host's `gh` is signed in to.
    GhAuth,
    /// The agent's home volume.
    Home,
}

impl MountKind {
    pub const ALL: [Self; 9] = [
        Self::Session,
        Self::Git,
        Self::Runtime,
        Self::Images,
        Self::Skills,
        Self::GitConfig,
        Self::Harness,
        Self::GhAuth,
        Self::Home,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "Session folder",
            Self::Git => "Git repository",
            Self::Runtime => "Girard runtime files",
            Self::Images => "Saved images and ticket files",
            Self::Skills => "Global skills",
            Self::GitConfig => "Git config",
            Self::Harness => "Harness sign-in folder",
            Self::GhAuth => "GitHub CLI sign-in",
            Self::Home => "Home folder",
        }
    }

    /// Mounts sessions can't start without; the home folder is Girard's own
    /// volume, not a host folder.
    pub fn required(self) -> bool {
        matches!(self, Self::Session | Self::Runtime | Self::Home)
    }

    pub fn read_only(self) -> bool {
        // The sign-ins are copies: nothing done with them changes the host's.
        matches!(
            self,
            Self::Runtime | Self::Images | Self::Skills | Self::GitConfig | Self::GhAuth
        )
    }

    /// What the agent loses when the mount is switched off.
    pub fn off_note(self) -> &'static str {
        match self {
            Self::Git => "git fails in ticket worktrees, whose history lives in the main checkout",
            Self::GitConfig => "commits lack your name and email",
            Self::Images => "the agent can't open attached files or saved images",
            Self::Skills => "the agent can't use global skills",
            Self::Harness => {
                "the agent signs in inside the sandbox; the sign-in is kept in its home volume"
            }
            Self::GhAuth => "`gh` isn't signed in, so it and https pushes through it fail",
            Self::Session | Self::Runtime | Self::Home => "",
        }
    }

    /// How [`SandboxMounts::summary`] names it.
    fn phrase(self) -> &'static str {
        match self {
            Self::Session => "the session's folder",
            Self::Git => "its git repository",
            Self::Runtime => "Girard's runtime files",
            Self::Images => "saved images and ticket files",
            Self::Skills => "the agent's global skills",
            Self::GitConfig => "your git config",
            Self::Harness => "the harness's sign-in folder",
            Self::GhAuth => "your GitHub CLI sign-ins",
            Self::Home => "a home volume of its own",
        }
    }

    fn bit(self) -> u8 {
        match self {
            Self::Git => 1,
            Self::GitConfig => 2,
            Self::Images => 4,
            Self::Harness => 8,
            Self::GhAuth => 16,
            Self::Skills => 32,
            Self::Session | Self::Runtime | Self::Home => 0,
        }
    }
}

/// Which of the optional mounts a sandbox's containers get; all of them
/// unless switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxMounts {
    pub git: bool,
    pub git_config: bool,
    pub images: bool,
    pub harness: bool,
    pub gh_auth: bool,
    pub skills: bool,
}

impl Default for SandboxMounts {
    fn default() -> Self {
        Self {
            git: true,
            git_config: true,
            images: true,
            harness: true,
            gh_auth: true,
            skills: true,
        }
    }
}

impl SandboxMounts {
    pub fn enabled(&self, kind: MountKind) -> bool {
        match kind {
            MountKind::Git => self.git,
            MountKind::GitConfig => self.git_config,
            MountKind::Images => self.images,
            MountKind::Harness => self.harness,
            MountKind::GhAuth => self.gh_auth,
            MountKind::Skills => self.skills,
            MountKind::Session | MountKind::Runtime | MountKind::Home => true,
        }
    }

    /// Switches mount `kind`; required mounts stay on.
    pub fn set(&mut self, kind: MountKind, on: bool) {
        match kind {
            MountKind::Git => self.git = on,
            MountKind::GitConfig => self.git_config = on,
            MountKind::Images => self.images = on,
            MountKind::Harness => self.harness = on,
            MountKind::GhAuth => self.gh_auth = on,
            MountKind::Skills => self.skills = on,
            MountKind::Session | MountKind::Runtime | MountKind::Home => {}
        }
    }

    /// A short code of the mounts that are on, for container fingerprints.
    pub fn code(&self) -> String {
        let bits = MountKind::ALL
            .iter()
            .filter(|k| self.enabled(**k))
            .fold(0, |bits, k| bits | k.bit());
        format!("m{bits:x}")
    }

    /// What a container of the sandbox sees, as a sentence.
    pub fn summary(&self) -> String {
        let seen: Vec<&str> = MountKind::ALL
            .iter()
            .filter(|k| self.enabled(**k))
            .map(|k| k.phrase())
            .collect();
        let (last, rest) = seen.split_last().expect("required mounts are always on");
        format!(
            "Sees {} and {last}, on this computer's network.",
            rest.join(", ")
        )
    }
}

/// The folder a harness keeps its sign-in and conversations in, and the
/// variable that points the CLI at it.
pub fn harness_config_dir(
    harness: HarnessKind,
    home: &Path,
    var: impl Fn(&str) -> Option<String>,
) -> (PathBuf, Option<&'static str>) {
    let spec = harness.spec();
    let dir = spec.config_dir_in(home, var);
    // Claude Code keeps `.claude.json` in its config folder only when told
    // where that is; next to it in the home folder it would be a single
    // file mount, which its atomic saves can't replace.
    let pointed =
        matches!(harness, HarnessKind::ClaudeCode | HarnessKind::Codex).then_some(spec.config_env);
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
    pub mounts: SandboxMounts,
    /// The global skills the container mounts, by name; none when the
    /// sandbox doesn't mount skills. Not in the fingerprint: a skill saved
    /// later shows up in the session's next container.
    pub skills: Vec<String>,
}

impl ContainerSpec {
    pub fn image(&self) -> String {
        image_tag(&self.sandbox_id, &self.dockerfile)
    }

    pub fn hash(&self) -> String {
        dockerfile_hash(&self.dockerfile)
    }

    /// Its image, mounts, harness (whose config folder it mounts), runtime
    /// and agent (whose home volume it mounts): a running container with
    /// another fingerprint is started again.
    pub fn fingerprint(&self) -> String {
        format!(
            "{}-{}-{}-{}-{}",
            self.hash(),
            self.mounts.code(),
            self.harness.id(),
            self.runtime.id(),
            self.agent_id
        )
    }

    /// The session's container name.
    pub fn name(&self) -> String {
        container_name(&self.session_id)
    }
}

pub fn container_name(session_id: &str) -> String {
    format!("girard-{session_id}")
}

/// What a session's container uses, as podman reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerStats {
    pub session: String,
    /// Memory as podman writes it: `12.5MB / 8.2GB`.
    pub memory_text: String,
    /// Memory in use, in bytes, when podman's text could be read.
    pub memory: Option<u64>,
    /// CPU time used since the container started, in nanoseconds; `None` when
    /// this podman can't report it.
    pub cpu_nanos: Option<u64>,
}

/// The use of each running session container: they run outside Girard's
/// process tree. Blocking; runs podman two or three times.
pub fn session_stats() -> Vec<ContainerStats> {
    let Some(podman) = podman_path() else {
        return Vec::new();
    };
    let filter = format!("label={SESSION_LABEL}");
    let Ok(names) = std::process::Command::new(&podman)
        .args(["ps", "--filter", &filter, "--format", "{{.Names}}"])
        .output()
    else {
        return Vec::new();
    };
    let names: Vec<String> = String::from_utf8_lossy(&names.stdout)
        .lines()
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let stats = |format: &str| {
        let output = std::process::Command::new(&podman)
            .args(["stats", "--no-stream", "--format", format])
            .args(&names)
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        Some(parse_stats(&String::from_utf8_lossy(&output.stdout)))
    };
    // A podman too old to know `.CPUNano` refuses the whole template.
    stats("{{.Name}}\t{{.MemUsage}}\t{{.CPUNano}}")
        .or_else(|| stats("{{.Name}}\t{{.MemUsage}}"))
        .unwrap_or_default()
}

/// `podman stats` lines of name, `used / limit` memory and, when asked,
/// CPU nanoseconds.
fn parse_stats(text: &str) -> Vec<ContainerStats> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next()?.trim();
            let memory_text = fields.next()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(ContainerStats {
                session: name.strip_prefix("girard-").unwrap_or(name).to_string(),
                memory: memory_text.split('/').next().and_then(parse_size),
                memory_text: memory_text.to_string(),
                cpu_nanos: fields.next().and_then(|cpu| cpu.trim().parse().ok()),
            })
        })
        .collect()
}

/// A size as podman prints it, in bytes: `512kB`, `12.5MB`, `1.2GiB`, or
/// with an exponent near a unit's limit, `1e+03MB`.
fn parse_size(text: &str) -> Option<u64> {
    const UNITS: [(&str, f64); 10] = [
        ("KiB", 1024.),
        ("MiB", 1048576.),
        ("GiB", 1073741824.),
        ("TiB", 1099511627776.),
        ("kB", 1e3),
        ("KB", 1e3),
        ("MB", 1e6),
        ("GB", 1e9),
        ("TB", 1e12),
        ("B", 1.),
    ];
    let text = text.trim();
    UNITS.iter().find_map(|&(unit, scale)| {
        let number: f64 = text.strip_suffix(unit)?.trim().parse().ok()?;
        (number.is_finite() && number >= 0.).then_some((number * scale) as u64)
    })
}

/// Where a container keeps the copies of the host's `gh` sign-ins: a
/// tmpfs, so the tokens are gone with the container.
pub const GH_CONFIG_DIR: &str = "/run/girard/gh";

/// The per-agent volume that is the container's home folder, so caches
/// outlive a container. Agents sharing a sandbox don't share it.
pub fn home_volume(agent_id: &str) -> String {
    format!("girard-home-{agent_id}")
}

/// What a session container mounts: its folder, the git folder of the
/// checkout it is a worktree of, Girard's per-process files, saved images and
/// the agent's global skills (read-only), the user's git config (read-only)
/// and the harness's config folder; those the sandbox switched off left out. `harness_dir` is
/// `None` when the harness's folder isn't mounted.
pub fn mounts(
    spec: &ContainerSpec,
    home: &Path,
    git_common_dir: Option<&Path>,
    harness_dir: Option<&Path>,
) -> Vec<Mount> {
    let on = |kind| spec.mounts.enabled(kind);
    let mut mounts = vec![Mount::rw(spec.cwd.clone())];
    if let Some(git) = git_common_dir
        && !git.starts_with(&spec.cwd)
        && on(MountKind::Git)
    {
        mounts.push(Mount::rw(git.to_path_buf()));
    }
    mounts.push(Mount::ro(crate::store::runtime_dir()));
    if on(MountKind::Images) {
        mounts.push(Mount::ro(crate::store::images_dir()));
        mounts.push(Mount::ro(crate::kanban::attachments::files_dir()));
    }
    if on(MountKind::Skills) {
        // Podman can't bind a folder that isn't there.
        for dir in spec
            .skills
            .iter()
            .map(|name| crate::skills::dir().join(name))
        {
            if dir.is_dir() {
                mounts.push(Mount::ro(dir));
            }
        }
    }
    if on(MountKind::GitConfig) {
        for config in git_config_paths(home) {
            if config.exists() {
                mounts.push(Mount::ro(config));
            }
        }
    }
    if let Some(dir) = harness_dir
        && on(MountKind::Harness)
    {
        mounts.push(Mount::rw(dir.to_path_buf()));
    }
    // Girard's own harness runs in the app and keeps each conversation's
    // transcript and saved outputs there; its commands, run here, read and
    // edit them.
    if spec.harness.spec().in_process {
        mounts.push(Mount::rw(harness_sessions_dir()));
    }
    mounts
}

/// Where Girard's own harness keeps its conversations.
pub fn harness_sessions_dir() -> PathBuf {
    crate::store::data_dir().join("harness").join("sessions")
}

/// The global skills among `mounts`, by name.
pub fn mounted_skills(mounts: &[Mount]) -> Vec<String> {
    let dir = crate::skills::dir();
    mounts
        .iter()
        .filter(|m| m.path.parent() == Some(dir.as_path()))
        .filter_map(|m| Some(m.path.file_name()?.to_str()?.to_string()))
        .collect()
}

/// The user's git config files, which containers may mount.
pub fn git_config_paths(home: &Path) -> [PathBuf; 2] {
    [home.join(".gitconfig"), home.join(".config/git")]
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
        &format!("{FINGERPRINT_LABEL}={}", spec.fingerprint()),
        "--label",
        &format!("{SKILLS_LABEL}={}", mounted_skills(mounts).join(",")),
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
    if spec.mounts.enabled(MountKind::GhAuth) {
        args.extend([
            "--tmpfs".into(),
            format!("{GH_CONFIG_DIR}:rw,mode=1777"),
            "-e".into(),
            format!("GH_CONFIG_DIR={GH_CONFIG_DIR}"),
        ]);
    }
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
