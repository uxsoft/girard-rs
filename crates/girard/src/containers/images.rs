//! Sandboxes' container images: which are built, and the builds Girard runs
//! one at a time, ahead of the sessions that need them. An image is named by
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

use super::{AGENT_LABEL, ContainerRuntime, HASH_LABEL, SANDBOX_LABEL, dockerfile_hash, image_tag};
use crate::kanban::hooks::OutputTail;
use crate::runtime;

/// A built image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    /// Seconds since the Unix epoch.
    pub created: i64,
    pub size: u64,
}

/// Where a sandbox's image for one Dockerfile stands.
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

/// The latest build of a sandbox's image.
#[derive(Clone, Debug)]
pub struct Build {
    pub hash: String,
    pub status: ImageStatus,
    pub log: OutputTail,
    pub finished_at: Option<DateTime<Local>>,
}

struct Job {
    sandbox_id: String,
    dockerfile: String,
    runtime: ContainerRuntime,
    no_cache: bool,
}

struct Running {
    sandbox_id: String,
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

pub fn init(cx: &mut App) {
    let hub = cx.new(|cx| {
        let mut hub = ImageHub::new();
        hub.refresh(true, cx);
        hub
    });
    crate::hub::set(cx, hub);
}

/// The shared hub; created on first use when [`init`] wasn't called
/// (tests), without asking podman for its images.
pub fn hub(cx: &mut App) -> Entity<ImageHub> {
    crate::hub::get_or_init(cx, |cx| cx.new(|_| ImageHub::new()))
}

impl ImageHub {
    fn new() -> Self {
        ImageHub {
            podman: super::podman_path(),
            images: HashMap::new(),
            refreshed: false,
            builds: HashMap::new(),
            queue: VecDeque::new(),
            running: None,
            waiters: HashMap::new(),
            _refresh: None,
        }
    }

    /// Where the image for sandbox `sandbox_id`'s `dockerfile` stands.
    pub fn status(&self, sandbox_id: &str, dockerfile: &str) -> ImageStatus {
        let hash = dockerfile_hash(dockerfile);
        if let Some(build) = self.builds.get(sandbox_id).filter(|b| b.hash == hash)
            && !matches!(build.status, ImageStatus::Ready(_))
        {
            return build.status.clone();
        }
        if let Some(info) = self.images.get(&image_tag(sandbox_id, dockerfile)) {
            return ImageStatus::Ready(*info);
        }
        if self.refreshed || self.podman.is_none() {
            ImageStatus::NotBuilt
        } else {
            ImageStatus::Unknown
        }
    }

    /// Sandbox `sandbox_id`'s latest build, when it was of `dockerfile`.
    pub fn build_of(&self, sandbox_id: &str, dockerfile: &str) -> Option<&Build> {
        let hash = dockerfile_hash(dockerfile);
        self.builds.get(sandbox_id).filter(|b| b.hash == hash)
    }

    /// Shows sandbox `sandbox_id`'s image for `dockerfile` as `status`, with
    /// `log`, for previews.
    #[cfg(test)]
    pub fn preview(&mut self, sandbox_id: &str, dockerfile: &str, status: ImageStatus, log: &str) {
        let mut tail = OutputTail::default();
        tail.push(log);
        if let ImageStatus::Ready(info) = status {
            self.images.insert(image_tag(sandbox_id, dockerfile), info);
        }
        self.refreshed = true;
        self.builds.insert(
            sandbox_id.to_string(),
            Build {
                hash: dockerfile_hash(dockerfile),
                status,
                log: tail,
                finished_at: None,
            },
        );
    }

    /// Queues a build of `dockerfile` for sandbox `sandbox_id`, unless one is
    /// queued or running already. `no_cache` rebuilds every layer, e.g. for
    /// a newer CLI.
    pub fn build(
        &mut self,
        sandbox_id: &str,
        dockerfile: &str,
        runtime: ContainerRuntime,
        no_cache: bool,
        cx: &mut Context<Self>,
    ) {
        let hash = dockerfile_hash(dockerfile);
        if self
            .builds
            .get(sandbox_id)
            .is_some_and(|b| b.hash == hash && b.status.is_busy())
        {
            return;
        }
        // A newer Dockerfile replaces one still waiting its turn.
        self.queue.retain(|job| job.sandbox_id != sandbox_id);
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.sandbox_id == sandbox_id)
        {
            self.cancel(sandbox_id, cx);
        }
        self.builds.insert(
            sandbox_id.to_string(),
            Build {
                hash,
                status: ImageStatus::Queued,
                log: OutputTail::default(),
                finished_at: None,
            },
        );
        self.queue.push_back(Job {
            sandbox_id: sandbox_id.to_string(),
            dockerfile: dockerfile.to_string(),
            runtime,
            no_cache,
        });
        self.pump(cx);
        cx.notify();
    }

    /// Resolves once sandbox `sandbox_id`'s image for `dockerfile` exists,
    /// building it if nothing else is.
    pub fn ensure_built(
        &mut self,
        sandbox_id: &str,
        dockerfile: &str,
        runtime: ContainerRuntime,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let tag = image_tag(sandbox_id, dockerfile);
        if self.images.contains_key(&tag) {
            let _ = tx.send(Ok(()));
            return rx;
        }
        self.waiters.entry(tag).or_default().push(tx);
        if !self.status(sandbox_id, dockerfile).is_busy() {
            self.build(sandbox_id, dockerfile, runtime, false, cx);
        }
        rx
    }

    /// Stops sandbox `sandbox_id`'s build, queued or running.
    pub fn cancel(&mut self, sandbox_id: &str, cx: &mut Context<Self>) {
        let before = self.queue.len();
        self.queue.retain(|job| job.sandbox_id != sandbox_id);
        let mut cancelled_tag = None;
        if before != self.queue.len() {
            cancelled_tag = self
                .builds
                .get(sandbox_id)
                .map(|b| format!("{}:{}", super::image_repository(sandbox_id), b.hash));
        }
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.sandbox_id == sandbox_id)
        {
            // Dropping the task kills `podman build`.
            cancelled_tag = self.running.take().map(|r| r.tag);
        }
        let Some(tag) = cancelled_tag else {
            return;
        };
        if let Some(build) = self.builds.get_mut(sandbox_id) {
            build.status = ImageStatus::Cancelled;
            build.log.push("\nCancelled.\n");
            build.finished_at = Some(Local::now());
        }
        self.answer(&tag, Err("The image build was cancelled.".into()));
        self.pump(cx);
        cx.notify();
    }

    /// Asks podman which images exist; `startup` then queues builds for
    /// sandboxes whose image is missing, and removes older versions' images.
    pub fn refresh(&mut self, startup: bool, cx: &mut Context<Self>) {
        let Some(podman) = self.podman.clone() else {
            return;
        };
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let listed = runtime::on_tokio(async move { list_images(&podman).await }).await;
            this.update(cx, |this, cx| {
                match listed {
                    Ok(images) => this.images = images,
                    Err(err) => tracing::warn!("listing sandbox images: {err:#}"),
                }
                this.refreshed = true;
                if startup {
                    this.build_missing(cx);
                    this.remove_agent_images();
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Queues builds for every sandbox without its image.
    fn build_missing(&mut self, cx: &mut Context<Self>) {
        let Some(sandboxes) = crate::sandboxes::try_hub(cx) else {
            return;
        };
        let missing: Vec<_> = sandboxes
            .read(cx)
            .sandboxes()
            .iter()
            .filter_map(|sandbox| {
                let config = sandbox.config.as_ref().ok()?;
                let dockerfile = sandbox.dockerfile.clone()?;
                Some((sandbox.id.clone(), dockerfile, config.runtime))
            })
            .collect();
        for (id, dockerfile, runtime) in missing {
            self.prebuild(&id, &dockerfile, runtime, false, cx);
        }
    }

    /// Builds sandbox `sandbox_id`'s image ahead of its first session, when
    /// it was never built; with `retry_failed` also when its last build
    /// failed or was cancelled, or podman wasn't asked yet.
    pub fn prebuild(
        &mut self,
        sandbox_id: &str,
        dockerfile: &str,
        runtime: ContainerRuntime,
        retry_failed: bool,
        cx: &mut Context<Self>,
    ) {
        let wanted = match self.status(sandbox_id, dockerfile) {
            ImageStatus::NotBuilt => true,
            ImageStatus::Unknown | ImageStatus::Failed(_) | ImageStatus::Cancelled => retry_failed,
            _ => false,
        };
        if wanted {
            self.build(sandbox_id, dockerfile, runtime, false, cx);
        }
    }

    /// Removes sandbox `sandbox_id`'s images, when it is deleted.
    pub fn remove_sandbox(&mut self, sandbox_id: &str, cx: &mut Context<Self>) {
        self.cancel(sandbox_id, cx);
        self.builds.remove(sandbox_id);
        let Some(podman) = self.podman.clone() else {
            return;
        };
        let repository = super::image_repository(sandbox_id);
        self.images
            .retain(|tag, _| !tag.starts_with(&format!("{repository}:")));
        let filter = format!("label={SANDBOX_LABEL}={sandbox_id}");
        runtime::rt().spawn_blocking(move || {
            if let Ok(ids) = super::podman_output(&podman, &["images", "-q", "--filter", &filter]) {
                for id in ids.split_whitespace() {
                    let _ = super::podman_output(&podman, &["image", "rm", "-f", id]);
                }
            }
        });
        cx.notify();
    }

    /// Removes agent `agent_id`'s home volume, when it is deleted. `-f`
    /// also removes the containers using it, stopping their sessions.
    pub fn remove_home(&self, agent_id: &str) {
        let Some(podman) = self.podman.clone() else {
            return;
        };
        let volume = super::home_volume(agent_id);
        runtime::rt().spawn_blocking(move || {
            let _ = super::podman_output(&podman, &["volume", "rm", "-f", &volume]);
        });
    }

    /// Removes the images older versions built per agent, before agents
    /// shared sandboxes; one a container still runs stays.
    fn remove_agent_images(&self) {
        let Some(podman) = self.podman.clone() else {
            return;
        };
        runtime::rt().spawn_blocking(move || {
            let filter = format!("label={AGENT_LABEL}");
            if let Ok(ids) = super::podman_output(&podman, &["images", "-q", "--filter", &filter]) {
                for id in ids.split_whitespace() {
                    let _ = super::podman_output(&podman, &["image", "rm", id]);
                }
            }
        });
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
            let tag = image_tag(&job.sandbox_id, &job.dockerfile);
            self.finished(
                &job.sandbox_id,
                &tag,
                Err("Podman isn't installed.".into()),
                cx,
            );
            return;
        };
        let tag = image_tag(&job.sandbox_id, &job.dockerfile);
        if let Some(build) = self.builds.get_mut(&job.sandbox_id) {
            build.status = ImageStatus::Building {
                started: Instant::now(),
            };
        }
        let sandbox_id = job.sandbox_id.clone();
        let running_sandbox = sandbox_id.clone();
        let task_tag = tag.clone();
        let task = cx.spawn(async move |this, cx| {
            let (tx, mut rx) = mpsc::unbounded::<String>();
            let work =
                runtime::on_tokio_cancellable(async move { build_image(&podman, &job, tx).await });
            let forward = async {
                while let Some(chunk) = rx.next().await {
                    let pushed = this.update(cx, |this, cx| {
                        if let Some(build) = this.builds.get_mut(&sandbox_id) {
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
                this.finished(&sandbox_id, &task_tag, result, cx);
            })
            .ok();
        });
        self.running = Some(Running {
            sandbox_id: running_sandbox,
            tag,
            _task: task,
        });
        cx.notify();
    }

    fn finished(
        &mut self,
        sandbox_id: &str,
        tag: &str,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(build) = self.builds.get_mut(sandbox_id) {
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
            // Older builds of this sandbox were pruned; podman knows sizes.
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

/// The sandbox images podman has, by tag.
async fn list_images(podman: &Path) -> Result<HashMap<String, ImageInfo>> {
    let output = tokio::process::Command::new(podman)
        .args([
            "images",
            "--filter",
            &format!("label={SANDBOX_LABEL}"),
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
/// removes the sandbox's older images.
async fn build_image(podman: &Path, job: &Job, log: mpsc::UnboundedSender<String>) -> Result<()> {
    let tag = image_tag(&job.sandbox_id, &job.dockerfile);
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
        format!("{SANDBOX_LABEL}={}", job.sandbox_id),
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
    // Older images of this sandbox: in use by a running session, they stay.
    let filter = format!("label={SANDBOX_LABEL}={}", job.sandbox_id);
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

/// Builds `dockerfile` for sandbox `sandbox_id` the way the hub does, for tests
/// against a real podman.
#[cfg(test)]
pub(crate) async fn build_for_test(
    podman: &Path,
    sandbox_id: &str,
    dockerfile: &str,
) -> Result<String> {
    let (tx, mut rx) = mpsc::unbounded();
    let job = Job {
        sandbox_id: sandbox_id.into(),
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
            {"Id": "a", "Names": ["localhost/girard-sandbox-dev:0123456789abcdef"], "Created": 1700000000, "Size": 12345},
            {"Id": "b", "Created": 1, "Size": 2}
        ]"#;
        let images = parse_images(json);
        assert_eq!(
            images.get("localhost/girard-sandbox-dev:0123456789abcdef"),
            Some(&ImageInfo {
                created: 1_700_000_000,
                size: 12345
            })
        );
        assert_eq!(images.len(), 1);
        assert!(parse_images(b"not json").is_empty());
    }
}
