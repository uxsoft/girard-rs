//! Sessions' containers: one per session, started from its sandbox's image
//! the first time something of the session runs in it, and kept until the
//! session is deleted or Girard quits. The harness, the session's terminal and
//! its ticket's worktree scripts all `podman exec` into it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use agent_core::container::ContainerExec;
use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use gpui_kit::*;

use super::{ContainerSpec, SESSION_LABEL, container_name, podman_output};
use crate::runtime;

/// Who waits for a session's container to start.
type Waiters = Vec<oneshot::Sender<Result<ContainerExec, String>>>;

struct Started {
    /// The container's [`ContainerSpec::fingerprint`].
    fingerprint: String,
    exec: ContainerExec,
    /// The global skills it mounts, by name.
    skills: Vec<String>,
}

pub struct ContainerHub {
    podman: Option<PathBuf>,
    /// Running containers by session id.
    running: HashMap<String, Started>,
    /// Sessions whose container is starting, with its fingerprint, and who
    /// waits for it.
    starting: HashMap<String, (String, Waiters)>,
    _tasks: Vec<Task<()>>,
}

/// How often idle containers are looked for; one idle at two looks in a
/// row is removed.
const IDLE_CHECK: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Creates the hub and removes containers left from an earlier run: their
/// processes ended with it. Containers left idle are removed later on.
pub fn init(cx: &mut App) {
    let hub = hub(cx);
    let podman = hub.read(cx).podman.clone();
    if let Some(podman) = podman.clone() {
        runtime::rt().spawn_blocking(move || remove_all(&podman));
    }
    if let Some(podman) = podman {
        let weak = hub.downgrade();
        cx.spawn(async move |cx| {
            let mut idle_before: Vec<String> = Vec::new();
            loop {
                cx.background_executor().timer(IDLE_CHECK).await;
                let check = podman.clone();
                let idle = runtime::on_tokio(async move {
                    tokio::task::spawn_blocking(move || Ok(idle_containers(&check)))
                        .await
                        .map_err(anyhow::Error::from)?
                })
                .await
                .unwrap_or_default();
                let stale: Vec<String> = idle
                    .iter()
                    .filter(|name| idle_before.contains(name))
                    .cloned()
                    .collect();
                idle_before = idle;
                if stale.is_empty() {
                    continue;
                }
                if weak
                    .update(cx, |hub, _| {
                        hub.running
                            .retain(|_, started| !stale.contains(&started.exec.container));
                    })
                    .is_err()
                {
                    break;
                }
                let podman = podman.clone();
                runtime::rt().spawn_blocking(move || {
                    for name in stale {
                        let _ = podman_output(&podman, &["rm", "-f", "-t", "0", &name]);
                    }
                });
            }
        })
        .detach();
    }
    cx.on_app_quit(|cx| {
        let podman =
            crate::hub::try_get::<ContainerHub>(cx).and_then(|hub| hub.read(cx).podman.clone());
        async move {
            if let Some(podman) = podman {
                remove_all(&podman);
            }
        }
    })
    .detach();
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<ContainerHub> {
    crate::hub::get_or_init(cx, |cx| {
        cx.new(|_| ContainerHub {
            podman: super::podman_path(),
            running: HashMap::new(),
            starting: HashMap::new(),
            _tasks: Vec::new(),
        })
    })
}

/// Session containers running nothing but their idle `sleep`.
fn idle_containers(podman: &Path) -> Vec<String> {
    let filter = format!("label={SESSION_LABEL}");
    let Ok(names) = podman_output(
        podman,
        &["ps", "--filter", &filter, "--format", "{{.Names}}"],
    ) else {
        return Vec::new();
    };
    names
        .lines()
        .filter(|name| !name.is_empty())
        .filter(|name| {
            podman_output(podman, &["top", name, "args"]).is_ok_and(|top| only_idle(&top))
        })
        .map(str::to_string)
        .collect()
}

/// Whether `podman top … args` lists only the container's init and sleep.
fn only_idle(top: &str) -> bool {
    top.lines()
        .skip(1)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .all(|line| line.starts_with("/run/podman-init") || line == "sleep infinity")
}

/// Removes every session container.
fn remove_all(podman: &Path) {
    let filter = format!("label={SESSION_LABEL}");
    let Ok(ids) = podman_output(podman, &["ps", "-aq", "--filter", &filter]) else {
        return;
    };
    let ids: Vec<&str> = ids.split_whitespace().collect();
    if !ids.is_empty() {
        let mut args = vec!["rm", "-f", "-t", "0"];
        args.extend(ids);
        let _ = podman_output(podman, &args);
    }
}

impl ContainerHub {
    /// The running container of `spec`'s session, when it runs `spec`'s
    /// image with its mounts.
    pub fn ready(&self, spec: &ContainerSpec) -> Option<ContainerExec> {
        self.running
            .get(&spec.session_id)
            .filter(|started| started.fingerprint == spec.fingerprint())
            .map(|started| started.exec.clone())
    }

    /// The global skills the running container of `spec`'s session mounts,
    /// when it runs `spec`'s image with its mounts. A skill saved since it
    /// started isn't among them.
    pub fn mounted_skills(&self, spec: &ContainerSpec) -> Option<&[String]> {
        self.running
            .get(&spec.session_id)
            .filter(|started| started.fingerprint == spec.fingerprint())
            .map(|started| started.skills.as_slice())
    }

    /// Resolves to the session's running container, starting it (again,
    /// when its image or mounts changed) if needed. The image must exist.
    pub fn ensure_running(
        &mut self,
        spec: &ContainerSpec,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Result<ContainerExec, String>> {
        let (tx, rx) = oneshot::channel();
        if let Some(exec) = self.ready(spec) {
            let _ = tx.send(Ok(exec));
            return rx;
        }
        let Some(podman) = self.podman.clone() else {
            let _ = tx.send(Err("Podman isn't installed.".into()));
            return rx;
        };
        let fingerprint = spec.fingerprint();
        if let Some((starting, waiters)) = self.starting.get_mut(&spec.session_id)
            && *starting == fingerprint
        {
            waiters.push(tx);
            return rx;
        }
        self.starting
            .insert(spec.session_id.clone(), (fingerprint.clone(), vec![tx]));
        let spec = spec.clone();
        let task = cx.spawn(async move |this, cx| {
            let session = spec.session_id.clone();
            let result = runtime::on_tokio(async move {
                tokio::task::spawn_blocking(move || start(&podman, &spec))
                    .await
                    .context("Starting the container")?
            })
            .await
            .map_err(|e| format!("{e:#}"));
            this.update(cx, |this, _| {
                let Some((_, waiters)) = this.starting.remove(&session) else {
                    return;
                };
                let result = result.map(|(exec, skills)| {
                    this.running.insert(
                        session,
                        Started {
                            fingerprint,
                            exec: exec.clone(),
                            skills,
                        },
                    );
                    exec
                });
                for waiter in waiters {
                    let _ = waiter.send(result.clone());
                }
            })
            .ok();
        });
        self._tasks.retain(|t| !t.is_ready());
        self._tasks.push(task);
        rx
    }

    /// Stops trusting that session `session_id`'s container runs: the next
    /// [`Self::ensure_running`] asks podman.
    pub fn forget(&mut self, session_id: &str) {
        self.running.remove(session_id);
    }

    /// Records `spec`'s container as running, without podman.
    #[cfg(test)]
    pub fn mark_running(&mut self, spec: &ContainerSpec, exec: ContainerExec) {
        self.running.insert(
            spec.session_id.clone(),
            Started {
                fingerprint: spec.fingerprint(),
                exec,
                skills: spec.skills.clone(),
            },
        );
    }
}

/// Builds `spec`'s image when it is missing, then starts its container.
pub fn prepare(spec: ContainerSpec, cx: &mut App) -> Task<Result<ContainerExec, String>> {
    let built = super::images::hub(cx).update(cx, |hub, cx| {
        hub.ensure_built(&spec.sandbox_id, &spec.dockerfile, spec.runtime, cx)
    });
    cx.spawn(async move |cx| {
        built
            .await
            .unwrap_or_else(|_| Err("The image build stopped.".into()))?;
        let started = cx.update(|cx| hub(cx).update(cx, |hub, cx| hub.ensure_running(&spec, cx)));
        started
            .await
            .unwrap_or_else(|_| Err("The container didn't start.".into()))
    })
}

/// Removes session `session_id`'s container, if it has one, when the
/// session is deleted.
pub fn remove_container(session_id: &str) {
    let Some(podman) = super::podman_path() else {
        return;
    };
    let name = container_name(session_id);
    runtime::rt().spawn_blocking(move || {
        let _ = podman_output(&podman, &["rm", "-f", "-t", "0", &name]);
    });
}

/// Starts `spec`'s container, blocking, when its image is built; for work
/// off the UI thread, like a worktree's teardown.
pub fn start_blocking(spec: &ContainerSpec) -> Result<ContainerExec> {
    let podman = super::podman_path().context("Podman isn't installed.")?;
    let image = spec.image();
    if podman_output(&podman, &["image", "exists", &image]).is_err() {
        anyhow::bail!(
            "The “{}” sandbox image isn't built. Build it in Settings → Sandboxes.",
            spec.sandbox_name
        );
    }
    start(&podman, spec).map(|(exec, _)| exec)
}

/// Starts `spec`'s container unless it already runs its image with its
/// mounts; with the global skills it mounts.
fn start(podman: &Path, spec: &ContainerSpec) -> Result<(ContainerExec, Vec<String>)> {
    let name = spec.name();
    let exec = ContainerExec {
        podman: podman.to_path_buf(),
        container: name.clone(),
    };
    let label = |name: &str| format!("{{{{index .Config.Labels \"{name}\"}}}}");
    if let Ok(state) = podman_output(
        podman,
        &[
            "container",
            "inspect",
            &name,
            "--format",
            &format!(
                "{{{{.State.Running}}}} {} {}",
                label(super::FINGERPRINT_LABEL),
                label(super::SKILLS_LABEL)
            ),
        ],
    ) {
        let mut words = state.split_whitespace();
        if words.next() == Some("true") && words.next() == Some(spec.fingerprint().as_str()) {
            return Ok((exec, label_skills(words.next().unwrap_or_default())));
        }
    }
    let _ = podman_output(podman, &["rm", "-f", "-t", "0", &name]);
    let home = dirs::home_dir().context("No home folder")?;
    // Without its host folder, the harness keeps its sign-in in its
    // default folder, in the home volume.
    let harness = spec
        .mounts
        .enabled(super::MountKind::Harness)
        // Girard's own harness runs in the app; only its commands run here.
        .then_some(())
        .filter(|()| !spec.harness.spec().in_process)
        .map(|()| super::harness_config_dir(spec.harness, &home, |name| std::env::var(name).ok()));
    let mut dirs = vec![
        crate::store::runtime_dir(),
        crate::store::images_dir(),
        crate::kanban::attachments::files_dir(),
    ];
    dirs.extend(harness.as_ref().map(|(dir, _)| dir.clone()));
    if spec.harness.spec().in_process {
        dirs.push(super::harness_sessions_dir());
    }
    for dir in dirs {
        std::fs::create_dir_all(&dir).with_context(|| format!("Creating {}", dir.display()))?;
    }
    let git = git_common_dir(&spec.cwd);
    let harness_dir = harness.as_ref().map(|(dir, _)| dir.as_path());
    let mounts = super::mounts(spec, &home, git.as_deref(), harness_dir);
    let mut env = Vec::new();
    if let Some((dir, Some(pointer))) = &harness {
        env.push((pointer.to_string(), dir.display().to_string()));
    }
    let args = super::run_args(spec, &home, &mounts, &env);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    podman_output(podman, &args).context("Starting the container")?;
    let skills = super::mounted_skills(&mounts);
    if spec.mounts.enabled(super::MountKind::GhAuth)
        && let Err(err) = copy_gh_sign_ins(podman, &name)
    {
        tracing::warn!("Copying gh sign-ins into {name}: {err:#}");
    }
    Ok((exec, skills))
}

/// The skill names in a container's [`super::SKILLS_LABEL`]; podman shows a
/// missing label as `<no value>`.
fn label_skills(label: &str) -> Vec<String> {
    label
        .split(',')
        .filter(|name| crate::skills::validate_name(name).is_ok())
        .map(str::to_string)
        .collect()
}

/// Writes the accounts the host's `gh` is signed in to into container
/// `name`'s [`super::GH_CONFIG_DIR`], through stdin so the tokens never show
/// in a process list.
fn copy_gh_sign_ins(podman: &Path, name: &str) -> Result<()> {
    let sign_ins = crate::github::sign_ins()?;
    if sign_ins.is_empty() {
        return Ok(());
    }
    let hosts = crate::github::hosts_yml(&sign_ins);
    let script = format!("umask 077 && cat > {}/hosts.yml", super::GH_CONFIG_DIR);
    podman_input(podman, &["exec", "-i", name, "sh", "-c", &script], &hosts)
}

/// A blocking `podman` call fed `input` on stdin; fails with its stderr.
fn podman_input(podman: &Path, args: &[&str], input: &str) -> Result<()> {
    use std::io::Write as _;
    let mut child = std::process::Command::new(podman)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("Running {}", podman.display()))?;
    let written = child
        .stdin
        .take()
        .context("podman's stdin")?
        .write_all(input.as_bytes());
    let output = child.wait_with_output()?;
    written.context("Writing to podman")?;
    if !output.status.success() {
        anyhow::bail!(
            "podman {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// The git folder of the checkout `cwd` is in: for a worktree, the main
/// checkout's.
fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    let out = crate::git::git_stdout(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let path = String::from_utf8_lossy(&out).trim().to_string();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn tells_idle_containers() {
        let idle = "COMMAND\n/run/podman-init -- sleep infinity \nsleep infinity\n";
        assert!(only_idle(idle));
        let busy = format!("{idle}claude --output-format stream-json\n");
        assert!(!only_idle(&busy));
        assert!(!only_idle(&format!("{idle}bash -l\n")));
    }

    #[::core::prelude::v1::test]
    fn reads_the_skills_label() {
        assert_eq!(label_skills("alpha,beta"), ["alpha", "beta"]);
        assert!(label_skills("").is_empty());
        assert!(label_skills("<no value>").is_empty());
    }
}
