//! Sessions' containers: one per session, started from its agent's image
//! the first time something of the session runs in it, and kept until the
//! session is deleted or Wisp quits. The harness, the session's terminal and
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
    hash: String,
    exec: ContainerExec,
}

pub struct ContainerHub {
    podman: Option<PathBuf>,
    /// Running containers by session id.
    running: HashMap<String, Started>,
    /// Sessions whose container is starting, and who waits for it.
    starting: HashMap<String, (String, Waiters)>,
    _tasks: Vec<Task<()>>,
}

struct GlobalContainers(Entity<ContainerHub>);
impl Global for GlobalContainers {}

/// Creates the hub and removes containers left from an earlier run: their
/// processes ended with it.
pub fn init(cx: &mut App) {
    let hub = hub(cx);
    let podman = hub.read(cx).podman.clone();
    if let Some(podman) = podman {
        runtime::rt().spawn_blocking(move || remove_all(&podman));
    }
    cx.on_app_quit(|cx| {
        let podman = cx
            .try_global::<GlobalContainers>()
            .and_then(|hub| hub.0.read(cx).podman.clone());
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
    if let Some(hub) = cx.try_global::<GlobalContainers>() {
        return hub.0.clone();
    }
    let hub = cx.new(|_| ContainerHub {
        podman: super::podman_path(),
        running: HashMap::new(),
        starting: HashMap::new(),
        _tasks: Vec::new(),
    });
    cx.set_global(GlobalContainers(hub.clone()));
    hub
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
    /// image.
    pub fn ready(&self, spec: &ContainerSpec) -> Option<ContainerExec> {
        self.running
            .get(&spec.session_id)
            .filter(|started| started.hash == spec.hash())
            .map(|started| started.exec.clone())
    }

    /// Resolves to the session's running container, starting it (again,
    /// when its image changed) if needed. The image must exist.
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
        let hash = spec.hash();
        if let Some((starting, waiters)) = self.starting.get_mut(&spec.session_id)
            && *starting == hash
        {
            waiters.push(tx);
            return rx;
        }
        self.starting
            .insert(spec.session_id.clone(), (hash.clone(), vec![tx]));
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
                if let Ok(exec) = &result {
                    this.running.insert(
                        session,
                        Started {
                            hash,
                            exec: exec.clone(),
                        },
                    );
                }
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
                hash: spec.hash(),
                exec,
            },
        );
    }
}

/// Builds `spec`'s image when it is missing, then starts its container.
pub fn prepare(spec: ContainerSpec, cx: &mut App) -> Task<Result<ContainerExec, String>> {
    let built = super::images::hub(cx).update(cx, |hub, cx| {
        hub.ensure_built(&spec.agent_id, &spec.dockerfile, spec.runtime, cx)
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
#[cfg_attr(test, allow(dead_code))]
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
            "{}'s container image isn't built. Build it in Settings → Agents.",
            spec.agent_name
        );
    }
    start(&podman, spec)
}

/// Starts `spec`'s container unless it already runs its image.
fn start(podman: &Path, spec: &ContainerSpec) -> Result<ContainerExec> {
    let name = spec.name();
    let exec = ContainerExec {
        podman: podman.to_path_buf(),
        container: name.clone(),
    };
    let label = format!("{{{{index .Config.Labels \"{}\"}}}}", super::HASH_LABEL);
    if let Ok(state) = podman_output(
        podman,
        &[
            "container",
            "inspect",
            &name,
            "--format",
            &format!("{{{{.State.Running}}}} {label}"),
        ],
    ) && state.trim() == format!("true {}", spec.hash())
    {
        return Ok(exec);
    }
    let _ = podman_output(podman, &["rm", "-f", "-t", "0", &name]);
    let home = dirs::home_dir().context("No home folder")?;
    let (harness_dir, pointer) =
        super::harness_config_dir(spec.harness, &home, |name| std::env::var(name).ok());
    for dir in [
        harness_dir.clone(),
        crate::store::runtime_dir(),
        crate::store::images_dir(),
    ] {
        std::fs::create_dir_all(&dir).with_context(|| format!("Creating {}", dir.display()))?;
    }
    let git = git_common_dir(&spec.cwd);
    let mounts = super::mounts(spec, &home, git.as_deref(), &harness_dir);
    let mut env = Vec::new();
    if let Some(pointer) = pointer {
        env.push((pointer.to_string(), harness_dir.display().to_string()));
    }
    let args = super::run_args(spec, &home, &mounts, &env);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    podman_output(podman, &args).context("Starting the container")?;
    Ok(exec)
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
