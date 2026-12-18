//! Ollama's own API: what is installed, what a model can do, and pulling,
//! deleting and preparing models.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context as _, Result, bail};
use futures::{Stream, StreamExt as _};
use serde::Deserialize;
use serde_json::{Value, json};

/// Where Ollama listens unless told otherwise.
pub const DEFAULT_HOST: &str = "http://localhost:11434";

/// The namespace of the copies Girard makes of a model to set its context
/// window (see [`context_variant`]); they're never shown as models.
pub const VARIANT_NAMESPACE: &str = "girard/";

/// How long a probe waits for Ollama to answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// The server to use: the configured host, else `OLLAMA_HOST` (as Ollama's
/// own CLI reads it), else [`DEFAULT_HOST`].
pub fn resolve_host(configured: Option<&str>) -> String {
    let env = std::env::var("OLLAMA_HOST").ok();
    resolve_host_with(configured, env.as_deref())
}

pub(crate) fn resolve_host_with(configured: Option<&str>, env: Option<&str>) -> String {
    let raw = configured
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .or(env.map(str::trim).filter(|h| !h.is_empty()));
    let Some(raw) = raw else {
        return DEFAULT_HOST.to_string();
    };
    let raw = raw.trim_end_matches('/');
    let with_scheme = if raw.contains("://") {
        raw.to_string()
    } else {
        format!("http://{raw}")
    };
    // `OLLAMA_HOST=0.0.0.0` (listen everywhere) is reached on this computer.
    let with_scheme = with_scheme.replace("://0.0.0.0", "://localhost");
    let (scheme, rest) = with_scheme
        .split_once("://")
        .unwrap_or(("http", &with_scheme));
    let authority = rest.split('/').next().unwrap_or(rest);
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty());
    if has_port {
        with_scheme
    } else {
        let path = &rest[authority.len()..];
        format!("{scheme}://{authority}:11434{path}")
    }
}

/// Whether `host` is this computer, where Girard can tell whether Ollama is
/// installed and how much disk its models use.
pub fn is_local(host: &str) -> bool {
    let rest = host.split_once("://").map_or(host, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    let name = authority.rsplit_once(':').map_or(authority, |(n, _)| n);
    matches!(name, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// Whether Ollama is installed on this computer, running or not.
pub fn installed() -> bool {
    agent_core::find_tool("ollama", "GIRARD_OLLAMA_PATH").is_some() || app_installed()
}

/// Whether the Ollama app is in its usual place (macOS, Windows).
fn app_installed() -> bool {
    #[cfg(target_os = "macos")]
    if std::path::Path::new("/Applications/Ollama.app").exists() {
        return true;
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && std::path::Path::new(&local)
            .join("Programs/Ollama/ollama.exe")
            .exists()
    {
        return true;
    }
    false
}

/// What a probe found at the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OllamaStatus {
    Running {
        version: String,
    },
    /// Nothing answers at this computer's Ollama address.
    NotRunning {
        installed: bool,
    },
    /// Another computer's Ollama couldn't be reached.
    Unreachable(String),
}

impl OllamaStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    /// What to tell the user when Ollama can't be used, naming `host`.
    pub fn problem(&self, host: &str) -> Option<String> {
        let shown = display_host(host);
        match self {
            Self::Running { .. } => None,
            Self::NotRunning { installed: false } => Some(
                "Ollama isn't installed. Get it from ollama.com, then check again.".to_string(),
            ),
            Self::NotRunning { installed: true } => Some(format!(
                "Ollama isn't running at {shown}. Open the Ollama app, or run `ollama serve`."
            )),
            Self::Unreachable(error) => Some(format!("Couldn't reach Ollama at {shown}: {error}")),
        }
    }
}

/// `host` without its scheme, as shown to the user.
pub fn display_host(host: &str) -> String {
    host.split_once("://")
        .map_or(host, |(_, r)| r)
        .trim_end_matches('/')
        .to_string()
}

/// A model installed in Ollama.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalModel {
    /// `name:tag`, as Ollama and the harnesses know it.
    pub name: String,
    /// Bytes on disk.
    pub size: u64,
    pub digest: String,
    pub modified_at: String,
    pub family: String,
    /// e.g. `30.5B`.
    pub parameter_size: String,
    /// e.g. `Q4_K_M`.
    pub quantization: String,
}

/// What `/api/show` says a model can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelDetails {
    /// `completion`, `tools`, `thinking`, `vision`, `embedding`, ...
    pub capabilities: Vec<String>,
    /// The longest context the model was trained for, in tokens.
    pub context_length: Option<u64>,
    /// What each token of context costs in key/value cache, in bytes (at
    /// Ollama's default f16 cache), when the model's shape says.
    pub kv_bytes_per_token: Option<u64>,
}

impl ModelDetails {
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// Agents need tool calls; a model without them can only chat.
    pub fn tools(&self) -> bool {
        self.has("tools")
    }
}

/// Where a pull is: Ollama's status line and the bytes done of all the
/// layers seen so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PullProgress {
    pub status: String,
    pub total: u64,
    pub completed: u64,
}

impl PullProgress {
    /// Done, from 0 to 1, once there is anything to download.
    pub fn fraction(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.completed as f64 / self.total as f64).min(1.0) as f32)
    }
}

/// The copy of `name` that Girard runs agents on, with its context window
/// set; `qwen3:8b` becomes `girard/qwen3:8b`.
pub fn context_variant(name: &str) -> String {
    let (model, tag) = name.rsplit_once(':').unwrap_or((name, "latest"));
    // A namespaced or hosted name (`user/model`, `hf.co/user/model`) can't
    // take another namespace in front.
    format!("{VARIANT_NAMESPACE}{}:{tag}", model.replace('/', "-"))
}

/// A client for one Ollama server.
#[derive(Clone)]
pub struct OllamaClient {
    base: String,
    http: reqwest::Client,
}

impl OllamaClient {
    /// `base` is the server's root, e.g. `http://localhost:11434`.
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            http: agent_core::http::streaming_client(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// The OpenAI-compatible API's base, which the gateway calls.
    pub fn openai_base(&self) -> String {
        format!("{}/v1", self.base)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn version(&self) -> Result<String> {
        let v: Value = self
            .http
            .get(self.url("/api/version"))
            .timeout(PROBE_TIMEOUT)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(v["version"].as_str().unwrap_or_default().to_string())
    }

    /// Whether Ollama answers, and if not, why.
    pub async fn probe(&self) -> OllamaStatus {
        match self.version().await {
            Ok(version) => OllamaStatus::Running { version },
            Err(_) if is_local(&self.base) => OllamaStatus::NotRunning {
                installed: installed(),
            },
            Err(error) => OllamaStatus::Unreachable(root_cause(&error)),
        }
    }

    /// The installed models, Girard's own context copies left out.
    pub async fn tags(&self) -> Result<Vec<LocalModel>> {
        let v: Value = self
            .http
            .get(self.url("/api/tags"))
            .timeout(PROBE_TIMEOUT * 4)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(parse_tags(&v))
    }

    pub async fn show(&self, name: &str) -> Result<ModelDetails> {
        let v: Value = self
            .http
            .post(self.url("/api/show"))
            .json(&json!({ "model": name }))
            .timeout(PROBE_TIMEOUT * 4)
            .send()
            .await?
            .error_for_status()
            .with_context(|| format!("reading {name}'s details"))?
            .json()
            .await?;
        Ok(parse_show(&v))
    }

    /// Downloads `name`, reporting progress. Dropping the stream cancels it;
    /// Ollama keeps what it got and resumes from there next time.
    pub fn pull(&self, name: &str) -> impl Stream<Item = Result<PullProgress>> + Send + 'static {
        let request = self
            .http
            .post(self.url("/api/pull"))
            .json(&json!({ "model": name, "stream": true }));
        let name = name.to_string();
        async_stream(async move |tx| {
            let resp = request.send().await?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                bail!(
                    "{}",
                    error_message(&body).unwrap_or_else(|| status.to_string())
                );
            }
            let mut layers: HashMap<String, (u64, u64)> = HashMap::new();
            let mut buf = Vec::new();
            let mut body = resp.bytes_stream();
            let mut done = false;
            while let Some(chunk) = body.next().await {
                buf.extend_from_slice(&chunk?);
                while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=nl).collect();
                    if let Some(progress) = pull_line(&line, &mut layers)? {
                        done |= progress.status == "success";
                        if tx.send(progress).await.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            if let Some(progress) = pull_line(&buf, &mut layers)? {
                done |= progress.status == "success";
                let _ = tx.send(progress).await;
            }
            if !done {
                bail!("The download of {name} stopped before it finished.");
            }
            Ok(())
        })
    }

    /// Deletes `name` and Girard's context copy of it.
    pub async fn delete(&self, name: &str) -> Result<()> {
        self.delete_one(name).await?;
        if let Err(error) = self.delete_one(&context_variant(name)).await {
            tracing::debug!("no context copy of {name} to delete: {error:#}");
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn delete_one_for_test(&self, name: &str) -> Result<()> {
        self.delete_one(name).await
    }

    async fn delete_one(&self, name: &str) -> Result<()> {
        let resp = self
            .http
            .delete(self.url("/api/delete"))
            .json(&json!({ "model": name }))
            .timeout(PROBE_TIMEOUT * 4)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "{}",
                error_message(&body).unwrap_or_else(|| status.to_string())
            );
        }
        Ok(())
    }

    /// Makes (or refreshes) the copy of `name` whose context window is
    /// `num_ctx` tokens, as Ollama's OpenAI-compatible API can't set it per
    /// request. Cheap: the copy shares the model's files. Returns its name.
    pub async fn ensure_context_variant(&self, name: &str, num_ctx: u64) -> Result<String> {
        let variant = context_variant(name);
        let resp = self
            .http
            .post(self.url("/api/create"))
            .json(&json!({
                "model": variant,
                "from": name,
                "parameters": { "num_ctx": num_ctx },
                "stream": false,
            }))
            .timeout(Duration::from_secs(60))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!(
                "Couldn't prepare {name}: {}",
                error_message(&body).unwrap_or_else(|| status.to_string())
            );
        }
        Ok(variant)
    }
}

/// Runs `f` with a sender and streams what it sends; an error it returns
/// ends the stream as its last item.
fn async_stream<T: Send + 'static, F>(
    f: impl FnOnce(tokio::sync::mpsc::Sender<T>) -> F + Send + 'static,
) -> impl Stream<Item = Result<T>> + Send + 'static
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel::<T>(16);
    let (err_tx, err_rx) = tokio::sync::oneshot::channel::<anyhow::Error>();
    let task = tokio::spawn(async move {
        if let Err(error) = f(tx).await {
            let _ = err_tx.send(error);
        }
    });
    let abort = AbortOnDrop(task.abort_handle());
    let items = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (Ok(item), rx))
    });
    let tail = futures::stream::once(async move { err_rx.await.ok() })
        .filter_map(|e| async move { e.map(Err) });
    items.chain(tail).map(move |item| {
        let _keep = &abort;
        item
    })
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One NDJSON line of a pull, folded into the running totals.
fn pull_line(
    line: &[u8],
    layers: &mut HashMap<String, (u64, u64)>,
) -> Result<Option<PullProgress>> {
    let line = String::from_utf8_lossy(line);
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    let v: Value = serde_json::from_str(line).context("reading Ollama's progress")?;
    if let Some(error) = v["error"].as_str() {
        bail!("{error}");
    }
    let status = v["status"].as_str().unwrap_or_default().to_string();
    if let (Some(digest), Some(total)) = (v["digest"].as_str(), v["total"].as_u64()) {
        let completed = v["completed"].as_u64().unwrap_or(0);
        let entry = layers.entry(digest.to_string()).or_default();
        *entry = (total, completed.max(entry.1));
    }
    let total = layers.values().map(|(t, _)| t).sum();
    let completed = layers.values().map(|(_, c)| c).sum();
    let completed = if status == "success" {
        total
    } else {
        completed
    };
    Ok(Some(PullProgress {
        status,
        total,
        completed,
    }))
}

/// `{"error": "..."}` from an Ollama error body.
pub(crate) fn error_message(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()?
        .get("error")?
        .as_str()
        .map(str::to_string)
}

fn root_cause(error: &anyhow::Error) -> String {
    error
        .chain()
        .last()
        .map(|e| e.to_string())
        .unwrap_or_else(|| error.to_string())
}

#[derive(Deserialize, Default)]
struct TagDetails {
    #[serde(default)]
    family: String,
    #[serde(default)]
    parameter_size: String,
    #[serde(default)]
    quantization_level: String,
}

pub(crate) fn parse_tags(v: &Value) -> Vec<LocalModel> {
    let mut models: Vec<LocalModel> = v["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let name = m["name"].as_str().or(m["model"].as_str())?.to_string();
            if name.starts_with(VARIANT_NAMESPACE) {
                return None;
            }
            let details: TagDetails =
                serde_json::from_value(m["details"].clone()).unwrap_or_default();
            Some(LocalModel {
                name,
                size: m["size"].as_u64().unwrap_or(0),
                digest: m["digest"].as_str().unwrap_or_default().to_string(),
                modified_at: m["modified_at"].as_str().unwrap_or_default().to_string(),
                family: details.family,
                parameter_size: details.parameter_size,
                quantization: details.quantization_level,
            })
        })
        .collect();
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

pub(crate) fn parse_show(v: &Value) -> ModelDetails {
    let capabilities = v["capabilities"]
        .as_array()
        .map(|caps| {
            caps.iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let info = &v["model_info"];
    let arch = info["general.architecture"].as_str().unwrap_or_default();
    let context_length = info[format!("{arch}.context_length")].as_u64().or_else(|| {
        // Some architectures report it under another prefix.
        info.as_object()?
            .iter()
            .find(|(k, _)| k.ends_with(".context_length"))
            .and_then(|(_, v)| v.as_u64())
    });
    ModelDetails {
        capabilities,
        context_length,
        kv_bytes_per_token: kv_bytes_per_token(info, arch),
    }
}

/// Key and value bytes per token of context: per layer, each key/value head
/// holds a key and a value vector of f16s. Where a layer count is a list
/// (models mixing layer kinds), the largest entry counts.
fn kv_bytes_per_token(info: &Value, arch: &str) -> Option<u64> {
    let num = |key: &str| {
        let v = &info[format!("{arch}.{key}")];
        v.as_u64()
            .or_else(|| v.as_array()?.iter().filter_map(Value::as_u64).max())
    };
    let layers = num("block_count")?;
    let heads = num("attention.head_count")?;
    let kv_heads = num("attention.head_count_kv").unwrap_or(heads);
    let head_dim = num("embedding_length")? / heads.max(1);
    let key = num("attention.key_length").unwrap_or(head_dim);
    let value = num("attention.value_length").unwrap_or(head_dim);
    Some(layers * kv_heads * (key + value) * 2).filter(|b| *b > 0)
}
