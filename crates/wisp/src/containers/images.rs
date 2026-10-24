//! Agents' container images: which are built, and the builds Wisp runs one
//! at a time, ahead of the sessions that need them. An image is named by
//! its Dockerfile's content, so a build is never stale and editing a
//! Dockerfile back finds the image built earlier.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Local};
use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use gpui_kit::*;
use tokio::io::{AsyncBufReadExt as _, BufReader};

use super::{AGENT_LABEL, ContainerRuntime, HASH_LABEL, dockerfile_hash, image_tag};
use crate::kanban::hooks::OutputTail;
use crate::runtime;

/// A built image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    /// Seconds since the Unix epoch.
    pub created: i64,
    pub size: u64,
}

/// Where an agent's image for one Dockerfile stands.
#[derive(Clone, Debug, PartialEq)]
pub enum ImageStatus {
    /// Podman hasn't been asked yet.
    Unknown,
    NotBuilt,
    Queued,
    Building {
        started: Instant,
    },
    Ready(ImageInfo),
    Failed(String),
    Cancelled,
}

impl ImageStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Queued | Self::Building { .. })
    }
}

/// The latest build of an agent's image.
#[derive(Clone, Debug)]
pub struct Build {
    pub hash: String,
    pub status: ImageStatus,
    pub log: OutputTail,
    pub finished_at: Option<DateTime<Local>>,
}

struct Job {
    agent_id: String,
    dockerfile: String,
    runtime: ContainerRuntime,
    no_cache: bool,
}

struct Running {
    agent_id: String,
    tag: String,
    _task: Task<()>,
}

pub struct ImageHub {
    podman: Option<PathBuf>,
    /// Built images by tag, as podman last listed them.
    images: HashMap<String, ImageInfo>,
    refreshed: bool,
    builds: HashMap<String, Build>,
    queue: VecDeque<Job>,
    running: Option<Running>,
    /// Sessions waiting for an image, by tag.
    waiters: HashMap<String, Vec<oneshot::Sender<Result<(), String>>>>,
    _refresh: Option<Task<()>>,
}

struct GlobalImages(Entity<ImageHub>);
impl Global for GlobalImages {}

pub fn init(cx: &mut App) {
    let hub = cx.new(|cx| {
        let mut hub = ImageHub {
            podman: super::podman_path(),
            images: HashMap::new(),
            refreshed: false,
            builds: HashMap::new(),
            queue: VecDeque::new(),
            running: None,
            waiters: HashMap::new(),
            _refresh: None,
        };
        hub.refresh(true, cx);
        hub
    });
    cx.set_global(GlobalImages(hub));
}

/// The shared hub; created on first use when [`init`] wasn't called (tests).
pub fn hub(cx: &mut App) -> Entity<ImageHub> {
    if let Some(hub) = cx.try_global::<GlobalImages>() {
        return hub.0.clone();
    }
    let hub = cx.new(|_| ImageHub {
        podman: super::podman_path(),
        images: HashMap::new(),
        refreshed: false,
        builds: HashMap::new(),
        queue: VecDeque::new(),
        running: None,
        waiters: HashMap::new(),
        _refresh: None,
    });
    cx.set_global(GlobalImages(hub.clone()));
    hub
}

impl ImageHub {
    /// Where the image for agent `agent_id`'s `dockerfile` stands.
    pub fn status(&self, agent_id: &str, dockerfile: &str) -> ImageStatus {
        let hash = dockerfile_hash(dockerfile);
        if let Some(build) = self.builds.get(agent_id).filter(|b| b.hash == hash)
            && !matches!(build.status, ImageStatus::Ready(_))
        {
            return build.status.clone();
        }
        if let Some(info) = self.images.get(&image_tag(agent_id, dockerfile)) {
            return ImageStatus::Ready(*info);
        }
        if self.refreshed || self.podman.is_none() {
            ImageStatus::NotBuilt
        } else {
            ImageStatus::Unknown
        }
    }

    /// Agent `agent_id`'s latest build, when it was of `dockerfile`.
    pub fn build_of(&self, agent_id: &str, dockerfile: &str) -> Option<&Build> {
        let hash = dockerfile_hash(dockerfile);
        self.builds.get(agent_id).filter(|b| b.hash == hash)
    }

    /// Shows agent `agent_id`'s image for `dockerfile` as `status`, with
    /// `log`, for previews.
    #[cfg(test)]
    pub fn preview(&mut self, agent_id: &str, dockerfile: &str, status: ImageStatus, log: &str) {
        let mut tail = OutputTail::default();
        tail.push(log);
        if let ImageStatus::Ready(info) = status {
            self.images.insert(image_tag(agent_id, dockerfile), info);
        }
        self.refreshed = true;
        self.builds.insert(
            agent_id.to_string(),
            Build {
                hash: dockerfile_hash(dockerfile),
                status,
                log: tail,
                finished_at: None,
            },
        );
    }

    /// Queues a build of `dockerfile` for agent `agent_id`, unless one is
    /// queued or running already. `no_cache` rebuilds every layer, e.g. for
    /// a newer CLI.
    pub fn build(
        &mut self,
        agent_id: &str,
        dockerfile: &str,
        runtime: ContainerRuntime,
        no_cache: bool,
        cx: &mut Context<Self>,
    ) {
        let hash = dockerfile_hash(dockerfile);
        if self
            .builds
            .get(agent_id)
            .is_some_and(|b| b.hash == hash && b.status.is_busy())
        {
            return;
        }
        // A newer Dockerfile replaces one still waiting its turn.
        self.queue.retain(|job| job.agent_id != agent_id);
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.agent_id == agent_id)
        {
            self.cancel(agent_id, cx);
        }
        self.builds.insert(
            agent_id.to_string(),
            Build {
                hash,
                status: ImageStatus::Queued,
                log: OutputTail::default(),
                finished_at: None,
            },
        );
        self.queue.push_back(Job {
            agent_id: agent_id.to_string(),
            dockerfile: dockerfile.to_string(),
            runtime,
            no_cache,
        });
        self.pump(cx);
        cx.notify();
    }

    /// Resolves once agent `agent_id`'s image for `dockerfile` exists,
    /// building it if nothing else is.
    pub fn ensure_built(
        &mut self,
        agent_id: &str,
        dockerfile: &str,
        runtime: ContainerRuntime,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let tag = image_tag(agent_id, dockerfile);
        if self.images.contains_key(&tag) {
            let _ = tx.send(Ok(()));
            return rx;
        }
        self.waiters.entry(tag).or_default().push(tx);
        if !self.status(agent_id, dockerfile).is_busy() {
            self.build(agent_id, dockerfile, runtime, false, cx);
        }
        rx
    }

    /// Stops agent `agent_id`'s build, queued or running.
    pub fn cancel(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let before = self.queue.len();
        self.queue.retain(|job| job.agent_id != agent_id);
        let mut cancelled_tag = None;
        if before != self.queue.len() {
            cancelled_tag = self
                .builds
                .get(agent_id)
                .map(|b| format!("{}:{}", super::image_repository(agent_id), b.hash));
        }
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.agent_id == agent_id)
        {
            // Dropping the task kills `podman build`.
            cancelled_tag = self.running.take().map(|r| r.tag);
        }
        let Some(tag) = cancelled_tag else {
            return;
        };
        if let Some(build) = self.builds.get_mut(agent_id) {
            build.status = ImageStatus::Cancelled;
            build.log.push("\nCancelled.\n");
            build.finished_at = Some(Local::now());
        }
        self.answer(&tag, Err("The image build was cancelled.".into()));
        self.pump(cx);
        cx.notify();
    }

    /// Asks podman which images exist; `startup` then queues builds for
    /// container agents whose image is missing.
    pub fn refresh(&mut self, startup: bool, cx: &mut Context<Self>) {
        let Some(podman) = self.podman.clone() else {
            return;
        };
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let listed = runtime::on_tokio(async move { list_images(&podman).await }).await;
            this.update(cx, |this, cx| {
                match listed {
                    Ok(images) => this.images = images,
                    Err(err) => tracing::warn!("listing agent images: {err:#}"),
                }
                this.refreshed = true;
                if startup {
                    this.build_missing(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Queues builds for every container agent without its image.
    fn build_missing(&mut self, cx: &mut Context<Self>) {
        let Some(agents) = crate::agents::try_hub(cx) else {
            return;
        };
        let missing: Vec<_> = agents
            .read(cx)
            .agents()
            .iter()
            .filter_map(|agent| {
                let config = agent.config.as_ref().ok()?;
                let container = config.container.as_ref()?;
                let dockerfile = agent.dockerfile.clone()?;
                Some((agent.id.clone(), dockerfile, container.runtime))
            })
            .filter(|(id, dockerfile, _)| self.status(id, dockerfile) == ImageStatus::NotBuilt)
            .collect();
        for (id, dockerfile, runtime) in missing {
            self.build(&id, &dockerfile, runtime, false, cx);
        }
    }

    /// Removes agent `agent_id`'s images and home volume, when it is
    /// deleted.
    pub fn remove_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.cancel(agent_id, cx);
        self.builds.remove(agent_id);
        let Some(podman) = self.podman.clone() else {
            return;
        };
        let repository = super::image_repository(agent_id);
        self.images
            .retain(|tag, _| !tag.starts_with(&format!("{repository}:")));
        let label = format!("{AGENT_LABEL}={agent_id}");
        let volume = super::home_volume(agent_id);
        runtime::rt().spawn_blocking(move || {
            let filter = format!("label={label}");
            if let Ok(ids) = super::podman_output(&podman, &["images", "-q", "--filter", &filter]) {
                for id in ids.split_whitespace() {
                    let _ = super::podman_output(&podman, &["image", "rm", "-f", id]);
                }
            }
            let _ = super::podman_output(&podman, &["volume", "rm", "-f", &volume]);
        });
        cx.notify();
    }

    /// Starts the next queued build when none is running.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(job) = self.queue.pop_front() else {
            return;
        };
        let Some(podman) = self.podman.clone() else {
            let tag = image_tag(&job.agent_id, &job.dockerfile);
            self.finished(
                &job.agent_id,
                &tag,
                Err("Podman isn't installed.".into()),
                cx,
            );
            return;
        };
        let tag = image_tag(&job.agent_id, &job.dockerfile);
        if let Some(build) = self.builds.get_mut(&job.agent_id) {
            build.status = ImageStatus::Building {
                started: Instant::now(),
            };
        }
        let agent_id = job.agent_id.clone();
        let running_agent = agent_id.clone();
        let task_tag = tag.clone();
        let task = cx.spawn(async move |this, cx| {
            let (tx, mut rx) = mpsc::unbounded::<String>();
            let work =
                runtime::on_tokio_cancellable(async move { build_image(&podman, &job, tx).await });
            let forward = async {
                while let Some(chunk) = rx.next().await {
                    let pushed = this.update(cx, |this, cx| {
                        if let Some(build) = this.builds.get_mut(&agent_id) {
                            build.log.push(&chunk);
                            cx.notify();
                        }
                    });
                    if pushed.is_err() {
                        break;
                    }
                }
            };
            let (result, ()) = futures::join!(work, forward);
            this.update(cx, |this, cx| {
                this.running = None;
                let result = result.map_err(|e| format!("{e:#}"));
                this.finished(&agent_id, &task_tag, result, cx);
            })
            .ok();
        });
        self.running = Some(Running {
            agent_id: running_agent,
            tag,
            _task: task,
        });
        cx.notify();
    }

    fn finished(
        &mut self,
        agent_id: &str,
        tag: &str,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(build) = self.builds.get_mut(agent_id) {
            build.finished_at = Some(Local::now());
            build.status = match &result {
                Ok(()) => ImageStatus::Ready(ImageInfo {
                    created: Local::now().timestamp(),
                    size: 0,
                }),
                Err(error) => {
                    build.log.push(&format!("\n{error}\n"));
                    ImageStatus::Failed(error.clone())
                }
            };
        }
        if result.is_ok() {
            self.images.insert(
                tag.to_string(),
                ImageInfo {
                    created: Local::now().timestamp(),
                    size: 0,
                },
            );
            // Older builds of this agent were pruned; podman knows sizes.
            let repository = tag
                .rsplit_once(':')
                .map_or(tag, |(repo, _)| repo)
                .to_string();
            self.images
                .retain(|t, _| t == tag || !t.starts_with(&format!("{repository}:")));
            self.refresh(false, cx);
        }
        self.answer(tag, result);
        self.pump(cx);
        cx.notify();
    }

    fn answer(&mut self, tag: &str, result: Result<(), String>) {
        for waiter in self.waiters.remove(tag).unwrap_or_default() {
            let _ = waiter.send(result.clone());
        }
    }
}

/// The agent images podman has, by tag.
async fn list_images(podman: &Path) -> Result<HashMap<String, ImageInfo>> {
    let output = tokio::process::Command::new(podman)
        .args([
            "images",
            "--filter",
            &format!("label={AGENT_LABEL}"),
            "--format",
            "json",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .context("Running podman")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(parse_images(&output.stdout))
}

/// `podman images --format json`, by tag.
pub fn parse_images(json: &[u8]) -> HashMap<String, ImageInfo> {
    let Ok(serde_json::Value::Array(images)) = serde_json::from_slice(json) else {
        return HashMap::new();
    };
    let mut tags = HashMap::new();
    for image in images {
        let info = ImageInfo {
            created: image["Created"].as_i64().unwrap_or_default(),
            size: image["Size"].as_u64().unwrap_or_default(),
        };
        for name in image["Names"].as_array().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                tags.insert(name.to_string(), info);
            }
        }
    }
    tags
}

/// Removes the build's context folder however the build ends.
struct ContextDir(PathBuf);
impl Drop for ContextDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Builds `job`'s image, sending podman's output to `log`; then starts it
/// once, so the first session doesn't pay for setting up its storage, and
/// removes the agent's older images.
async fn build_image(podman: &Path, job: &Job, log: mpsc::UnboundedSender<String>) -> Result<()> {
    let tag = image_tag(&job.agent_id, &job.dockerfile);
    let exists = tokio::process::Command::new(podman)
        .args(["image", "exists", &tag])
        .stdin(Stdio::null())
        .status()
        .await
        .context("Running podman")?;
    if exists.success() && !job.no_cache {
        let _ = log.unbounded_send(format!("{tag} is already built.\n"));
        return Ok(());
    }
    let dir =
        ContextDir(crate::store::runtime_dir().join(format!("build-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&dir.0).context("Creating the build folder")?;
    let file = dir.0.join("Dockerfile");
    std::fs::write(&file, &job.dockerfile).context("Writing the Dockerfile")?;
    let mut args: Vec<String> = vec![
        "build".into(),
        "--pull=missing".into(),
        "-t".into(),
        tag.clone(),
        "--label".into(),
        format!("{AGENT_LABEL}={}", job.agent_id),
        "--label".into(),
        format!("{HASH_LABEL}={}", dockerfile_hash(&job.dockerfile)),
        "-f".into(),
        file.display().to_string(),
    ];
    if job.no_cache {
        args.push("--no-cache".into());
    }
    args.push(dir.0.display().to_string());
    let _ = log.unbounded_send(format!("$ podman {}\n", args.join(" ")));
    let code = run_logged(podman, &args, &log).await?;
    if code != Some(0) {
        match code {
            Some(code) => bail!("podman build failed with exit code {code}"),
            None => bail!("podman build was killed"),
        }
    }
    let _ = log.unbounded_send("Preparing the image for fast starts…\n".into());
    let mut warm: Vec<String> = vec!["run".into(), "--rm".into(), "--userns=keep-id".into()];
    warm.extend(job.runtime.args().iter().map(|a| a.to_string()));
    warm.extend(["--entrypoint".into(), "true".into(), tag.clone()]);
    let code = run_logged(podman, &warm, &log).await?;
    if code != Some(0) {
        bail!(
            "The image was built, but couldn't start{}",
            match job.runtime {
                ContainerRuntime::MicroVm => " as a MicroVM. Is crun-krun installed?",
                ContainerRuntime::Container => ".",
            }
        );
    }
    // Older images of this agent: in use by a running session, they stay.
    let filter = format!("label={AGENT_LABEL}={}", job.agent_id);
    if let Ok(output) = tokio::process::Command::new(podman)
        .args([
            "images",
            "--filter",
            &filter,
            "--format",
            "{{.Repository}}:{{.Tag}}",
        ])
        .stdin(Stdio::null())
        .output()
        .await
    {
        for old in String::from_utf8_lossy(&output.stdout).lines() {
            if old != tag && !old.is_empty() {
                let _ = tokio::process::Command::new(podman)
                    .args(["image", "rm", old])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
        }
    }
    let _ = log.unbounded_send(format!("Built {tag}.\n"));
    Ok(())
}

/// Runs podman with `args`, sending each line it prints to `log`; returns
/// its exit code. Dropping the future kills it.
pub(crate) async fn run_logged(
    podman: &Path,
    args: &[String],
    log: &mpsc::UnboundedSender<String>,
) -> Result<Option<i32>> {
    let mut child = tokio::process::Command::new(podman)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Running podman")?;
    let stdout = child.stdout.take().context("podman stdout")?;
    let stderr = child.stderr.take().context("podman stderr")?;
    let forward = |stream: Box<dyn tokio::io::AsyncRead + Unpin + Send>| {
        let log = log.clone();
        async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let _ = log.unbounded_send(format!("{line}\n"));
            }
        }
    };
    let (status, (), ()) = tokio::join!(
        child.wait(),
        forward(Box::new(stdout)),
        forward(Box::new(stderr))
    );
    Ok(status.context("Waiting for podman")?.code())
}

/// Builds `dockerfile` for agent `agent_id` the way the hub does, for tests
/// against a real podman.
#[cfg(test)]
pub(crate) async fn build_for_test(
    podman: &Path,
    agent_id: &str,
    dockerfile: &str,
) -> Result<String> {
    let (tx, mut rx) = mpsc::unbounded();
    let job = Job {
        agent_id: agent_id.into(),
        dockerfile: dockerfile.into(),
        runtime: ContainerRuntime::Container,
        no_cache: false,
    };
    build_image(podman, &job, tx).await?;
    let mut log = String::new();
    while let Ok(line) = rx.try_recv() {
        log.push_str(&line);
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn parses_podman_image_lists() {
        let json = br#"[
            {"Id": "a", "Names": ["localhost/wisp-agent-dev:0123456789abcdef"], "Created": 1700000000, "Size": 12345},
            {"Id": "b", "Created": 1, "Size": 2}
        ]"#;
        let images = parse_images(json);
        assert_eq!(
            images.get("localhost/wisp-agent-dev:0123456789abcdef"),
            Some(&ImageInfo {
                created: 1_700_000_000,
                size: 12345
            })
        );
        assert_eq!(images.len(), 1);
        assert!(parse_images(b"not json").is_empty());
    }
}
