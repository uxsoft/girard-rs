//! What subscription usage would have cost at public API prices.
//!
//! Token counts come from the CLIs' own logs on this computer (Claude Code's
//! `~/.claude/projects`, Codex's `~/.codex/sessions`), prices from LiteLLM's
//! public price list, cached for a day.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::{Duration, SystemTime},
};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Datelike as _, Local, TimeZone as _, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::usage::ApiValue;

const PRICES_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const PRICES_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

static CACHE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Where the price list is cached between runs; set once at startup.
pub fn set_cache_dir(dir: PathBuf) {
    let _ = CACHE_DIR.set(dir);
}

/// USD per token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_1h: f64,
}

#[derive(Debug, Default)]
pub struct Prices {
    models: HashMap<String, ModelPrice>,
}

impl Prices {
    /// Reads LiteLLM's `model_prices_and_context_window.json`.
    pub fn parse(json: &[u8]) -> Result<Self> {
        let v: Value = serde_json::from_slice(json).context("Unreadable price list")?;
        let models = v
            .as_object()
            .context("Unreadable price list")?
            .iter()
            .filter_map(|(name, e)| {
                let input = e["input_cost_per_token"].as_f64()?;
                let output = e["output_cost_per_token"].as_f64().unwrap_or_default();
                let cache_write = e["cache_creation_input_token_cost"]
                    .as_f64()
                    .unwrap_or(input);
                Some((
                    name.clone(),
                    ModelPrice {
                        input,
                        output,
                        cache_read: e["cache_read_input_token_cost"].as_f64().unwrap_or(input),
                        cache_write,
                        cache_write_1h: e["cache_creation_input_token_cost_above_1hr"]
                            .as_f64()
                            .unwrap_or(cache_write),
                    },
                ))
            })
            .collect();
        Ok(Self { models })
    }

    /// The price of `model`, trying the provider-prefixed and undated names
    /// LiteLLM also lists.
    pub fn get(&self, model: &str) -> Option<ModelPrice> {
        let undated = model
            .rsplit_once('-')
            .filter(|(_, date)| date.len() == 8 && date.chars().all(|c| c.is_ascii_digit()))
            .map(|(base, _)| base);
        let dashed = model.replace('.', "-");
        [Some(model), undated, Some(dashed.as_str())]
            .into_iter()
            .flatten()
            .flat_map(|m| {
                [
                    m.to_string(),
                    format!("anthropic/{m}"),
                    format!("openai/{m}"),
                ]
            })
            .find_map(|m| self.models.get(&m).copied())
    }
}

static MEMORY: Mutex<Option<(SystemTime, Arc<Prices>)>> = Mutex::new(None);

/// The price list [`prices`] last loaded, however old; `None` before it has.
pub fn loaded_prices() -> Option<Arc<Prices>> {
    MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|(_, prices)| prices.clone())
}

/// The price list, from memory, the cache file, or the web.
pub async fn prices() -> Result<Arc<Prices>> {
    if let Some((at, prices)) = MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        && at.elapsed().unwrap_or_default() < PRICES_MAX_AGE
    {
        return Ok(prices);
    }
    let cache = CACHE_DIR.get().map(|d| d.join("api-prices.json"));
    // A few MB: read and parsed off the runtime's few workers.
    let cached = match cache.clone() {
        Some(path) => tokio::task::spawn_blocking(move || {
            let age = std::fs::metadata(&path)
                .ok()?
                .modified()
                .ok()?
                .elapsed()
                .ok()?;
            Some((age, std::fs::read(&path).ok()?))
        })
        .await
        .ok()
        .flatten(),
        None => None,
    };
    let bytes = match cached {
        Some((age, bytes)) if age < PRICES_MAX_AGE => bytes,
        stale => match fetch_prices().await {
            Ok(bytes) => {
                if let Some(path) = &cache {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(path, &bytes);
                }
                bytes
            }
            Err(err) => match stale {
                Some((_, bytes)) => bytes,
                None => return Err(err),
            },
        },
    };
    let prices = Arc::new(
        tokio::task::spawn_blocking(move || Prices::parse(&bytes))
            .await
            .context("Parsing the price list")??,
    );
    *MEMORY.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((SystemTime::now(), prices.clone()));
    Ok(prices)
}

async fn fetch_prices() -> Result<Vec<u8>> {
    Ok(agent_core::http::builder()
        .build()?
        .get(PRICES_URL)
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()
        .context("Could not download API prices")?
        .bytes()
        .await?
        .to_vec())
}

/// Tokens of one model, split the way they're priced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenCount {
    /// Uncached input.
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub cache_write_1h: u64,
}

impl TokenCount {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write + self.cache_write_1h
    }

    pub fn add(&mut self, other: TokenCount) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.cache_write_1h += other.cache_write_1h;
    }

    pub fn cost(&self, p: ModelPrice) -> f64 {
        self.input as f64 * p.input
            + self.output as f64 * p.output
            + self.cache_read as f64 * p.cache_read
            + self.cache_write as f64 * p.cache_write
            + self.cache_write_1h as f64 * p.cache_write_1h
    }
}

/// Tokens by model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tally(pub BTreeMap<String, TokenCount>);

impl Tally {
    pub fn add(&mut self, model: &str, tokens: TokenCount) {
        self.0.entry(model.to_string()).or_default().add(tokens);
    }

    /// Adds every model of `other`.
    pub fn merge(&mut self, other: &Tally) {
        for (model, tokens) in &other.0 {
            self.add(model, *tokens);
        }
    }

    /// The tokens of every model together.
    pub fn tokens(&self) -> TokenCount {
        let mut total = TokenCount::default();
        for tokens in self.0.values() {
            total.add(*tokens);
        }
        total
    }

    /// The tally priced with `prices`; `source` says what was counted.
    pub fn value(&self, prices: &Prices, source: String) -> ApiValue {
        let mut value = ApiValue {
            amount_usd: 0.,
            tokens: 0,
            unpriced: Vec::new(),
            source,
        };
        for (model, tokens) in &self.0 {
            value.tokens += tokens.total();
            match prices.get(model) {
                Some(price) => value.amount_usd += tokens.cost(price),
                None => value.unpriced.push(model.clone()),
            }
        }
        value
    }
}

/// Midnight on the 1st of this month, local time.
pub fn month_start() -> DateTime<Utc> {
    let now = Local::now();
    Local
        .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
        .earliest()
        .map_or_else(Utc::now, |t| t.with_timezone(&Utc))
}

fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v["timestamp"].as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// `*.jsonl` files under `dir` modified since `since`.
fn logs_since(dir: &Path, since: DateTime<Utc>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            logs_since(&path, since, out);
        } else if path.extension().is_some_and(|e| e == "jsonl")
            && meta
                .modified()
                .is_ok_and(|m| DateTime::<Utc>::from(m) >= since)
        {
            out.push(path);
        }
    }
}

fn lines(path: &Path) -> impl Iterator<Item = Value> {
    std::fs::File::open(path)
        .into_iter()
        .flat_map(|f| BufReader::new(f).lines())
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
}

/// Claude Code's token use since `since`, from its transcripts. Messages are
/// logged once per content block, so each is counted once by id.
pub fn claude_code_tally(since: DateTime<Utc>) -> Tally {
    let mut files = Vec::new();
    if let Some(dir) = HarnessKind::ClaudeCode.spec().config_dir() {
        logs_since(&dir.join("projects"), since, &mut files);
    }
    let mut seen = HashSet::new();
    let mut tally = Tally::default();
    for file in files {
        claude_file(&file, Some(since), &mut seen, &mut tally);
    }
    tally
}

/// Claude Code's token use in conversations `ids`, their subagents included;
/// `None` unless every transcript is on this computer. A message a resumed
/// conversation repeats is counted once.
pub fn claude_code_conversations_tally(ids: &[&str]) -> Option<Tally> {
    claude_code_conversations_tally_in(&HarnessKind::ClaudeCode.spec().config_dir()?, ids)
}

fn claude_code_conversations_tally_in(config_dir: &Path, ids: &[&str]) -> Option<Tally> {
    let projects: Vec<PathBuf> = std::fs::read_dir(config_dir.join("projects"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    let mut seen = HashSet::new();
    let mut tally = Tally::default();
    for id in ids {
        let mut found = false;
        for dir in &projects {
            let main = dir.join(format!("{id}.jsonl"));
            if !main.is_file() {
                continue;
            }
            found = true;
            claude_scanned(&main, &mut seen, &mut tally);
            let subagents = std::fs::read_dir(dir.join(id).join("subagents"));
            for entry in subagents.into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "jsonl") {
                    claude_scanned(&path, &mut seen, &mut tally);
                }
            }
        }
        if !found {
            return None;
        }
    }
    Some(tally)
}

/// Adds the assistant messages of Claude Code transcript `path` logged since
/// `since` (all of them for `None`) that aren't in `seen` yet.
fn claude_file(
    path: &Path,
    since: Option<DateTime<Utc>>,
    seen: &mut HashSet<String>,
    tally: &mut Tally,
) {
    for v in lines(path) {
        if since.is_some_and(|since| timestamp(&v).is_none_or(|t| t < since)) {
            continue;
        }
        if let Some((id, model, tokens)) = claude_entry(&v)
            && seen.insert(id)
        {
            tally.add(&model, tokens);
        }
    }
}

/// An assistant message of a Claude Code transcript: its id (messages are
/// logged once per content block), model and tokens.
fn claude_entry(v: &Value) -> Option<(String, String, TokenCount)> {
    if v["type"] != "assistant" {
        return None;
    }
    let m = &v["message"];
    let (Some(model), Some(u)) = (m["model"].as_str(), m["usage"].as_object()) else {
        return None;
    };
    if model.starts_with('<') {
        return None;
    }
    let id = format!(
        "{}:{}",
        m["id"].as_str().unwrap_or_default(),
        v["requestId"].as_str().unwrap_or_default()
    );
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or_default();
    let write_1h = m["usage"]["cache_creation"]["ephemeral_1h_input_tokens"]
        .as_u64()
        .unwrap_or_default();
    Some((
        id,
        model.to_string(),
        TokenCount {
            input: n("input_tokens"),
            output: n("output_tokens"),
            cache_read: n("cache_read_input_tokens"),
            cache_write: n("cache_creation_input_tokens").saturating_sub(write_1h),
            cache_write_1h: write_1h,
        },
    ))
}

// MARK: Logs read so far

/// A log read up to `offset`, kept so the next count of a growing
/// conversation reads only what was added.
struct Scan {
    inode: u64,
    offset: u64,
    kind: ScanKind,
}

enum ScanKind {
    /// The assistant messages read.
    Claude(Vec<(String, String, TokenCount)>),
    Codex(CodexState),
    /// The API calls read: model and tokens.
    Copilot(Vec<(String, TokenCount)>),
}

static SCANS: Mutex<Option<HashMap<PathBuf, Scan>>> = Mutex::new(None);
/// Logs remembered at most; past this they are forgotten, and read again.
const MAX_SCANS: usize = 512;

fn file_id(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    return std::os::unix::fs::MetadataExt::ino(meta);
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// Reads what `path` gained since `scan` last read it, starting over (with
/// `fresh`) if the file was replaced or cut. Whole lines containing `needle`
/// are returned and remembered as read; a last line not ended yet is
/// returned apart, for counting without remembering it.
fn appended(
    path: &Path,
    scan: &mut Scan,
    fresh: impl FnOnce() -> ScanKind,
    needles: &[&str],
) -> (Vec<Value>, Option<Value>) {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Default::default();
    };
    let Ok(meta) = file.metadata() else {
        return Default::default();
    };
    let id = file_id(&meta);
    if id != scan.inode || meta.len() < scan.offset {
        *scan = Scan {
            inode: id,
            offset: 0,
            kind: fresh(),
        };
    }
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(scan.offset)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Default::default();
    }
    let parse = |line: &[u8]| -> Option<Value> {
        let line = std::str::from_utf8(line).ok()?;
        // Most lines count nothing; skip them before parsing.
        if !needles.iter().any(|needle| line.contains(needle)) {
            return None;
        }
        serde_json::from_str(line).ok()
    };
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |ix| ix + 1);
    let lines = bytes[..complete]
        .split(|b| *b == b'\n')
        .filter_map(parse)
        .collect();
    let tail = parse(&bytes[complete..]);
    scan.offset += complete as u64;
    (lines, tail)
}

/// Runs `f` on the remembered scan of `path`, made with `fresh` if none.
fn with_scan<R>(path: &Path, fresh: fn() -> ScanKind, f: impl FnOnce(&mut Scan) -> R) -> R {
    let mut scans = SCANS.lock().unwrap_or_else(PoisonError::into_inner);
    let scans = scans.get_or_insert_with(HashMap::new);
    if scans.len() >= MAX_SCANS && !scans.contains_key(path) {
        scans.clear();
    }
    let scan = scans.entry(path.to_path_buf()).or_insert_with(|| Scan {
        inode: 0,
        offset: 0,
        kind: fresh(),
    });
    f(scan)
}

/// [`claude_file`] of the whole transcript, reading only what it gained
/// since it was last counted.
fn claude_scanned(path: &Path, seen: &mut HashSet<String>, tally: &mut Tally) {
    let fresh = || ScanKind::Claude(Vec::new());
    with_scan(path, fresh, |scan| {
        if !matches!(scan.kind, ScanKind::Claude(_)) {
            scan.offset = 0;
            scan.kind = fresh();
        }
        let (lines, tail) = appended(path, scan, fresh, &["\"usage\""]);
        let ScanKind::Claude(entries) = &mut scan.kind else {
            return;
        };
        entries.extend(lines.iter().filter_map(claude_entry));
        let tail = tail.as_ref().and_then(claude_entry);
        for (id, model, tokens) in entries.iter().chain(tail.as_ref()) {
            if seen.insert(id.clone()) {
                tally.add(model, *tokens);
            }
        }
    })
}

/// Codex's token use since `since`, from its session logs: the growth of
/// each session's running total, under the model of the turn it's in.
pub fn codex_tally(since: DateTime<Utc>) -> Tally {
    let mut files = Vec::new();
    if let Some(dir) = HarnessKind::Codex.spec().config_dir() {
        logs_since(&dir.join("sessions"), since, &mut files);
    }
    let mut tally = Tally::default();
    for file in files {
        codex_file(&file, Some(since), &mut tally);
    }
    tally
}

/// Codex's token use in threads `ids`; `None` unless every log is on this
/// computer.
pub fn codex_threads_tally(ids: &[&str]) -> Option<Tally> {
    codex_threads_tally_in(&HarnessKind::Codex.spec().config_dir()?, ids)
}

fn codex_threads_tally_in(codex_home: &Path, ids: &[&str]) -> Option<Tally> {
    let mut tally = Tally::default();
    for id in ids {
        let suffix = format!("-{id}.jsonl");
        let mut files = Vec::new();
        for dir in ["sessions", "archived_sessions"] {
            logs_named(&codex_home.join(dir), &suffix, &mut files);
        }
        if files.is_empty() {
            return None;
        }
        for file in files {
            codex_scanned(&file, &mut tally);
        }
    }
    Some(tally)
}

/// The files and folders harness `kind` keeps for its conversation `id`
/// on this computer: Claude Code's transcript and subagents, Codex's
/// rollouts, Copilot CLI's session state.
pub fn conversation_logs(kind: HarnessKind, id: &str) -> Vec<PathBuf> {
    match kind.spec().config_dir() {
        Some(dir) => conversation_logs_in(kind, &dir, id),
        None => Vec::new(),
    }
}

fn conversation_logs_in(kind: HarnessKind, config_dir: &Path, id: &str) -> Vec<PathBuf> {
    // An id that isn't one name could reach outside the harness's folder.
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        return Vec::new();
    }
    let mut out = Vec::new();
    match kind {
        HarnessKind::ClaudeCode => {
            let projects = std::fs::read_dir(config_dir.join("projects"));
            for dir in projects.into_iter().flatten().flatten().map(|e| e.path()) {
                let main = dir.join(format!("{id}.jsonl"));
                if main.is_file() {
                    out.push(main);
                }
                let extra = dir.join(id);
                if extra.is_dir() {
                    out.push(extra);
                }
            }
        }
        HarnessKind::Codex => {
            for dir in ["sessions", "archived_sessions"] {
                logs_named(&config_dir.join(dir), &format!("-{id}.jsonl"), &mut out);
            }
        }
        HarnessKind::CopilotCli => {
            let dir = config_dir.join("session-state").join(id);
            if dir.is_dir() {
                out.push(dir);
            }
        }
        HarnessKind::Girard => {
            let dir = config_dir.join("harness").join("sessions").join(id);
            if dir.is_dir() {
                out.push(dir);
            }
        }
    }
    out
}

/// Deletes `paths` (files or folders), then the folders that held them if
/// that left them empty. Returns the bytes freed; the first failure is
/// reported after trying the rest.
pub fn remove_logs(paths: &[PathBuf]) -> Result<u64> {
    let mut freed = 0;
    let mut first_error = None;
    for path in paths {
        let size = disk_size(path);
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        match removed {
            Ok(()) => {
                freed += size;
                // Claude Code's per-folder project, or Codex's day folder.
                if let Some(parent) = path.parent() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                first_error.get_or_insert_with(|| {
                    anyhow::Error::new(e).context(format!("Cannot delete {}", path.display()))
                });
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(freed),
    }
}

/// The bytes `path` takes, its folder's files included; links aren't
/// followed.
pub fn disk_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| disk_size(&e.path()))
        .sum()
}

/// Files under `dir` whose names end in `suffix`.
fn logs_named(dir: &Path, suffix: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            logs_named(&path, suffix, out);
        } else if entry.file_name().to_string_lossy().ends_with(suffix) {
            out.push(path);
        }
    }
}

/// Adds the token use Codex log `path` records since `since` (all of it for
/// `None`).
fn codex_file(path: &Path, since: Option<DateTime<Utc>>, tally: &mut Tally) {
    let mut state = CodexState::default();
    for v in lines(path) {
        state.step(&v, since);
    }
    tally.merge(&state.tally);
}

/// A Codex log read so far: its running total grows, under the model of
/// the turn it's in.
#[derive(Clone)]
struct CodexState {
    model: String,
    last: TokenCount,
    tally: Tally,
}

impl Default for CodexState {
    fn default() -> Self {
        Self {
            model: "unknown".into(),
            last: TokenCount::default(),
            tally: Tally::default(),
        }
    }
}

impl CodexState {
    /// Reads log line `v`, counting growth logged since `since`.
    fn step(&mut self, v: &Value, since: Option<DateTime<Utc>>) {
        let p = &v["payload"];
        match v["type"].as_str() {
            Some("turn_context") => {
                if let Some(m) = p["model"].as_str() {
                    self.model = m.to_string();
                }
            }
            Some("event_msg") if p["type"] == "token_count" => {
                let t = &p["info"]["total_token_usage"];
                if t.is_null() {
                    return;
                }
                let n = |k: &str| t[k].as_u64().unwrap_or_default();
                // OpenAI counts cached input within input.
                let total = TokenCount {
                    input: n("input_tokens").saturating_sub(n("cached_input_tokens")),
                    output: n("output_tokens"),
                    cache_read: n("cached_input_tokens"),
                    cache_write: n("cache_write_input_tokens"),
                    cache_write_1h: 0,
                };
                let last = self.last;
                let delta = TokenCount {
                    input: total.input.saturating_sub(last.input),
                    output: total.output.saturating_sub(last.output),
                    cache_read: total.cache_read.saturating_sub(last.cache_read),
                    cache_write: total.cache_write.saturating_sub(last.cache_write),
                    cache_write_1h: 0,
                };
                self.last = total;
                let counted = since.is_none_or(|since| timestamp(v).is_some_and(|t| t >= since));
                if counted && delta.total() > 0 {
                    self.tally.add(&self.model, delta);
                }
            }
            _ => {}
        }
    }
}

/// [`codex_file`] of the whole log, reading only what it gained since it
/// was last counted.
fn codex_scanned(path: &Path, tally: &mut Tally) {
    let fresh = || ScanKind::Codex(CodexState::default());
    with_scan(path, fresh, |scan| {
        if !matches!(scan.kind, ScanKind::Codex(_)) {
            scan.offset = 0;
            scan.kind = fresh();
        }
        let (lines, tail) = appended(path, scan, fresh, &["token_count", "turn_context"]);
        let ScanKind::Codex(state) = &mut scan.kind else {
            return;
        };
        for v in &lines {
            state.step(v, None);
        }
        match tail {
            Some(v) => {
                let mut state = state.clone();
                state.step(&v, None);
                tally.merge(&state.tally);
            }
            None => tally.merge(&state.tally),
        }
    })
}

/// Girard's own harness's token use in sessions `ids`, from each session's
/// `usage.jsonl` (one line per model request: `model`, uncached `input`,
/// `output`, `cache_read`, `cache_write`); `None` unless every session's log
/// is on this computer.
pub fn girard_sessions_tally(ids: &[&str]) -> Option<Tally> {
    girard_sessions_tally_in(&HarnessKind::Girard.spec().config_dir()?, ids)
}

pub fn girard_sessions_tally_in(data_dir: &Path, ids: &[&str]) -> Option<Tally> {
    let mut tally = Tally::default();
    for id in ids {
        if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
            return None;
        }
        let log = data_dir
            .join("harness")
            .join("sessions")
            .join(id)
            .join("usage.jsonl");
        if !log.is_file() {
            return None;
        }
        for line in lines(&log) {
            let n = |key: &str| line[key].as_u64().unwrap_or(0);
            tally.add(
                line["model"].as_str().unwrap_or("unknown"),
                TokenCount {
                    input: n("input"),
                    output: n("output"),
                    cache_read: n("cache_read"),
                    cache_write: n("cache_write"),
                    cache_write_1h: 0,
                },
            );
        }
    }
    Some(tally)
}

/// Copilot CLI's token use in sessions `ids`; `None` unless every session's
/// log is on this computer.
pub fn copilot_sessions_tally(ids: &[&str]) -> Option<Tally> {
    copilot_sessions_tally_in(&HarnessKind::CopilotCli.spec().config_dir()?, ids)
}

fn copilot_sessions_tally_in(copilot_home: &Path, ids: &[&str]) -> Option<Tally> {
    let mut tally = Tally::default();
    for id in ids {
        let path = copilot_home
            .join("session-state")
            .join(id)
            .join("events.jsonl");
        if !path.is_file() {
            return None;
        }
        copilot_scanned(&path, &mut tally);
    }
    Some(tally)
}

/// One API call of a Copilot CLI session log (CLI 1.0.105): its model and
/// tokens.
fn copilot_entry(v: &Value) -> Option<(String, TokenCount)> {
    if v["type"] != "session.usage_record" {
        return None;
    }
    let u = &v["data"]["usage"];
    let model = u["model"].as_str()?;
    let n = |k: &str| u[k].as_u64().unwrap_or_default();
    let (cache_read, cache_write) = (n("cacheReadTokens"), n("cacheWriteTokens"));
    Some((
        model.to_string(),
        TokenCount {
            // Input counts the cached tokens too.
            input: n("inputTokens").saturating_sub(cache_read + cache_write),
            output: n("outputTokens"),
            cache_read,
            cache_write,
            cache_write_1h: 0,
        },
    ))
}

#[cfg(test)]
fn copilot_file(path: &Path, tally: &mut Tally) {
    for (model, tokens) in lines(path).filter_map(|v| copilot_entry(&v)) {
        tally.add(&model, tokens);
    }
}

/// [`copilot_file`], reading only what the log gained since it was last
/// counted.
fn copilot_scanned(path: &Path, tally: &mut Tally) {
    let fresh = || ScanKind::Copilot(Vec::new());
    with_scan(path, fresh, |scan| {
        if !matches!(scan.kind, ScanKind::Copilot(_)) {
            scan.offset = 0;
            scan.kind = fresh();
        }
        let (lines, tail) = appended(path, scan, fresh, &["session.usage_record"]);
        let ScanKind::Copilot(entries) = &mut scan.kind else {
            return;
        };
        entries.extend(lines.iter().filter_map(copilot_entry));
        let tail = tail.as_ref().and_then(copilot_entry);
        for (model, tokens) in entries.iter().chain(tail.as_ref()) {
            tally.add(model, *tokens);
        }
    })
}

/// `source` priced, or `None` when nothing was used or prices are unavailable.
pub async fn estimate(tally: Tally, source: String) -> Option<ApiValue> {
    if tally.0.is_empty() {
        return None;
    }
    match prices().await {
        Ok(prices) => Some(tally.value(&prices, source)),
        Err(err) => {
            tracing::warn!("API prices: {err:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRICES: &str = r#"{
        "sample_spec": {"input_cost_per_token": "n/a"},
        "claude-opus-5-5": {"input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05,
            "cache_read_input_token_cost": 2e-07, "cache_creation_input_token_cost": 5e-06,
            "cache_creation_input_token_cost_above_1hr": 8e-06},
        "openai/gpt-6.1-sol": {"input_cost_per_token": 2e-06, "output_cost_per_token": 1e-05,
            "cache_read_input_token_cost": 1e-07}
    }"#;

    #[test]
    fn prices_tokens() {
        let prices = Prices::parse(PRICES.as_bytes()).unwrap();
        assert!(prices.get("claude-opus-5-5-20261001").is_some());
        assert!(prices.get("gpt-6.1-sol").is_some());
        let mut tally = Tally::default();
        tally.add(
            "claude-opus-5-5",
            TokenCount {
                input: 1_000_000,
                output: 100_000,
                cache_read: 1_000_000,
                cache_write: 100_000,
                cache_write_1h: 0,
            },
        );
        tally.add(
            "codex-auto-review",
            TokenCount {
                input: 10,
                ..Default::default()
            },
        );
        let value = tally.value(&prices, "test".into());
        // 4 + 2 + 0.2 + 0.5
        assert!(
            (value.amount_usd - 6.7).abs() < 1e-9,
            "{}",
            value.amount_usd
        );
        assert_eq!(value.unpriced, ["codex-auto-review"]);
        assert_eq!(value.tokens, 2_200_010);
    }

    #[test]
    fn tallies_one_claude_conversation_with_its_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("-home-me-repo");
        std::fs::create_dir_all(project.join("abc").join("subagents")).unwrap();
        let msg = |id: &str, model: &str, input: u64| {
            format!(
                r#"{{"type":"assistant","requestId":"r-{id}","message":{{"id":"{id}","model":"{model}","usage":{{"input_tokens":{input},"output_tokens":5,"cache_read_input_tokens":100,"cache_creation_input_tokens":20}}}}}}"#
            )
        };
        // Logged once per content block: counted once.
        std::fs::write(
            project.join("abc.jsonl"),
            [
                msg("m1", "claude-opus-5-5", 10),
                msg("m1", "claude-opus-5-5", 10),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            project.join("abc").join("subagents").join("agent-1.jsonl"),
            msg("m2", "claude-haiku-4-5", 3),
        )
        .unwrap();
        std::fs::write(
            project.join("other.jsonl"),
            msg("m3", "claude-opus-5-5", 999),
        )
        .unwrap();
        // A resumed conversation repeating m1 doesn't count it again.
        std::fs::write(project.join("abd.jsonl"), msg("m1", "claude-opus-5-5", 10)).unwrap();
        let tally = claude_code_conversations_tally_in(dir.path(), &["abc", "abd"]).unwrap();
        assert_eq!(tally.0["claude-opus-5-5"].input, 10);
        assert_eq!(tally.0["claude-opus-5-5"].cache_read, 100);
        assert_eq!(tally.0["claude-opus-5-5"].cache_write, 20);
        assert_eq!(tally.0["claude-haiku-4-5"].input, 3);
        assert_eq!(tally.tokens().total(), 135 + 128);
        assert!(claude_code_conversations_tally_in(dir.path(), &["abc", "missing"]).is_none());
    }

    #[test]
    fn tallies_one_codex_thread() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir
            .path()
            .join("sessions")
            .join("2026")
            .join("10")
            .join("20");
        std::fs::create_dir_all(&day).unwrap();
        let count = |input: u64, cached: u64, output: u64| {
            format!(
                r#"{{"type":"event_msg","timestamp":"2026-10-20T10:00:00Z","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{input},"cached_input_tokens":{cached},"output_tokens":{output}}}}}}}}}"#
            )
        };
        let log = [
            r#"{"type":"turn_context","payload":{"model":"gpt-6.1-sol"}}"#.to_string(),
            count(100, 40, 10),
            count(300, 140, 30),
        ]
        .join("\n");
        std::fs::write(day.join("rollout-2026-10-20T10-00-00-t-1.jsonl"), log).unwrap();
        std::fs::write(
            day.join("rollout-2026-10-20T11-00-00-t-2.jsonl"),
            count(9, 0, 9),
        )
        .unwrap();
        let tally = codex_threads_tally_in(dir.path(), &["t-1"]).unwrap();
        assert_eq!(
            tally.0["gpt-6.1-sol"],
            TokenCount {
                input: 160,
                output: 30,
                cache_read: 140,
                ..Default::default()
            }
        );
        assert!(codex_threads_tally_in(dir.path(), &["t-1", "t-3"]).is_none());
        assert_eq!(
            codex_threads_tally_in(dir.path(), &["t-1", "t-2"])
                .unwrap()
                .tokens()
                .total(),
            330 + 18
        );
    }

    #[test]
    fn tallies_round_trip() {
        let mut tally = Tally::default();
        tally.add(
            "m",
            TokenCount {
                input: 1,
                output: 2,
                ..Default::default()
            },
        );
        let json = serde_json::to_value(&tally).unwrap();
        assert_eq!(json["m"]["output"], 2);
        assert_eq!(serde_json::from_value::<Tally>(json).unwrap(), tally);
    }

    /// Counts of whole files, as before logs were read incrementally.
    fn claude_whole(path: &Path) -> Tally {
        let mut tally = Tally::default();
        claude_file(path, None, &mut HashSet::new(), &mut tally);
        tally
    }

    fn copilot_whole(path: &Path) -> Tally {
        let mut tally = Tally::default();
        copilot_file(path, &mut tally);
        tally
    }

    fn copilot_line(n: u64) -> String {
        serde_json::json!({"type": "session.usage_record", "id": format!("e{n}"),
            "data": {"usage": {"model": format!("gpt-{}", n % 3), "inputTokens": n * 10,
                "outputTokens": n, "cacheReadTokens": n * 2, "cacheWriteTokens": 0,
                "apiCallId": "same"}}})
        .to_string()
    }

    #[test]
    fn copilot_sessions_count_each_api_call() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("session-state").join("s1");
        std::fs::create_dir_all(&dir).unwrap();
        // As Copilot CLI 1.0.105 logs it, around other events.
        let log = [
            r#"{"type":"session.start","data":{"sessionId":"s1"}}"#,
            r#"{"type":"session.usage_record","data":{"usage":{"model":"gpt-5-mini","inputTokens":1234,"outputTokens":5,"cacheReadTokens":1000,"cacheWriteTokens":0,"apiCallId":"c1"}},"id":"a"}"#,
            r#"{"type":"assistant.message","data":{"model":"gpt-5-mini","content":"OK"}}"#,
            r#"{"type":"session.usage_record","data":{"usage":{"model":"gpt-5-mini","inputTokens":1234,"outputTokens":5,"cacheReadTokens":1000,"cacheWriteTokens":0,"apiCallId":"c2"}},"id":"b"}"#,
        ];
        std::fs::write(dir.join("events.jsonl"), log.join("\n") + "\n").unwrap();
        let tally = copilot_sessions_tally_in(home.path(), &["s1"]).unwrap();
        assert_eq!(
            tally.0["gpt-5-mini"],
            TokenCount {
                input: 468,
                output: 10,
                cache_read: 2000,
                ..Default::default()
            }
        );
        // A session logged elsewhere (in a container) leaves it to Girard.
        assert_eq!(copilot_sessions_tally_in(home.path(), &["s1", "s2"]), None);
    }

    #[test]
    fn conversation_logs_are_found_and_removed() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let project = h.join("projects").join("-work-tree");
        std::fs::create_dir_all(project.join("c1").join("subagents")).unwrap();
        std::fs::write(project.join("c1.jsonl"), "x").unwrap();
        std::fs::write(project.join("c1").join("subagents").join("a.jsonl"), "yy").unwrap();
        std::fs::write(project.join("c2.jsonl"), "z").unwrap();
        let day = h.join("sessions").join("2026").join("10").join("31");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-10-31-t1.jsonl"), "abc").unwrap();
        std::fs::create_dir_all(h.join("session-state").join("s1")).unwrap();

        let claude = conversation_logs_in(HarnessKind::ClaudeCode, h, "c1");
        assert_eq!(claude.len(), 2);
        assert_eq!(remove_logs(&claude).unwrap(), 3);
        // The other conversation, and so its folder, stay.
        assert!(project.join("c2.jsonl").exists());
        let codex = conversation_logs_in(HarnessKind::Codex, h, "t1");
        assert_eq!(codex, vec![day.join("rollout-2026-10-31-t1.jsonl")]);
        remove_logs(&codex).unwrap();
        assert!(!day.exists());
        let copilot = conversation_logs_in(HarnessKind::CopilotCli, h, "s1");
        assert_eq!(copilot.len(), 1);
        assert!(conversation_logs_in(HarnessKind::CopilotCli, h, "../s1").is_empty());
        assert!(conversation_logs_in(HarnessKind::ClaudeCode, h, "missing").is_empty());
    }

    fn codex_whole(path: &Path) -> Tally {
        let mut tally = Tally::default();
        codex_file(path, None, &mut tally);
        tally
    }

    fn claude_line(n: u64) -> String {
        serde_json::json!({"type": "assistant", "requestId": format!("r{n}"),
            "message": {"id": format!("m{}", n / 2), "model": "claude-opus-5-5",
                "usage": {"input_tokens": n, "output_tokens": 2, "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 4,
                    "cache_creation": {"ephemeral_1h_input_tokens": 1}}}})
        .to_string()
    }

    fn codex_line(n: u64) -> String {
        if n.is_multiple_of(4) {
            serde_json::json!({"type": "turn_context", "payload": {"model": format!("gpt-{}", n / 4)}})
        } else {
            serde_json::json!({"type": "event_msg", "payload": {"type": "token_count",
                "info": {"total_token_usage": {"input_tokens": n * 10, "cached_input_tokens": n,
                    "output_tokens": n * 2}}}})
        }
        .to_string()
    }

    #[test]
    fn logs_read_incrementally_count_as_read_whole() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        for (name, line, whole, scanned) in [
            (
                "claude.jsonl",
                claude_line as fn(u64) -> String,
                claude_whole as fn(&Path) -> Tally,
                (|p: &Path| {
                    let mut t = Tally::default();
                    claude_scanned(p, &mut HashSet::new(), &mut t);
                    t
                }) as fn(&Path) -> Tally,
            ),
            ("codex.jsonl", codex_line, codex_whole, |p: &Path| {
                let mut t = Tally::default();
                codex_scanned(p, &mut t);
                t
            }),
            ("copilot.jsonl", copilot_line, copilot_whole, |p: &Path| {
                let mut t = Tally::default();
                copilot_scanned(p, &mut t);
                t
            }),
        ] {
            let path = dir.path().join(name);
            let mut file = std::fs::File::create(&path).unwrap();
            let mut n = 0;
            for round in 0..6 {
                for _ in 0..5 {
                    n += 1;
                    writeln!(file, "{}", line(n)).unwrap();
                    writeln!(file, "{{\"type\": \"user\"}}").unwrap();
                }
                if round == 3 {
                    // A line still being written counts once it's whole.
                    n += 1;
                    let partial = line(n);
                    write!(file, "{}", &partial[..partial.len() / 2]).unwrap();
                    assert_eq!(scanned(&path), whole(&path), "{name}: half a line");
                    writeln!(file, "{}", &partial[partial.len() / 2..]).unwrap();
                }
                assert_eq!(scanned(&path), whole(&path), "{name}: round {round}");
            }
            assert!(whole(&path).tokens().total() > 0);
            // Cut short, or replaced by another file: read again from the start.
            let bytes = std::fs::read(&path).unwrap();
            std::fs::write(&path, &bytes[..bytes.len() / 3]).unwrap();
            assert_eq!(scanned(&path), whole(&path), "{name}: cut");
            let other = dir.path().join("other");
            std::fs::write(&other, line(1000) + "\n").unwrap();
            std::fs::rename(&other, &path).unwrap();
            assert_eq!(scanned(&path), whole(&path), "{name}: replaced");
        }
    }

    /// Token counting over a long Claude Code transcript, once and again
    /// after the conversation grew; see scripts/perf-compare.sh.
    #[test]
    #[ignore = "perf bench; run via scripts/perf-compare.sh"]
    fn perf_bench_token_tally() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("-repo");
        std::fs::create_dir_all(&project).unwrap();
        let filler = "x".repeat(1500);
        let mut line = 0u64;
        let mut write = |file: &mut std::fs::File, n: usize| {
            for _ in 0..n {
                line += 1;
                let entry = if line.is_multiple_of(3) {
                    serde_json::json!({"type": "assistant", "requestId": format!("req_{line}"),
                        "timestamp": "2026-10-01T10:00:00Z",
                        "message": {"id": format!("msg_{line}"), "model": "claude-opus-5-5",
                            "content": [{"type": "text", "text": filler}],
                            "usage": {"input_tokens": 10, "output_tokens": 20,
                                "cache_read_input_tokens": 30, "cache_creation_input_tokens": 5}}})
                } else {
                    serde_json::json!({"type": "user", "timestamp": "2026-10-01T10:00:00Z",
                        "message": {"role": "user", "content": [{"type": "tool_result", "content": filler}]}})
                };
                writeln!(file, "{entry}").unwrap();
            }
        };
        let mut first = Vec::new();
        let mut again = Vec::new();
        // A conversation of its own per round, so the first scan is one.
        for round in 0..5 {
            let id = format!("conv{round}");
            let mut file = std::fs::File::create(project.join(format!("{id}.jsonl"))).unwrap();
            write(&mut file, 12_000);
            let start = std::time::Instant::now();
            let tally = claude_code_conversations_tally_in(dir.path(), &[&id]).unwrap();
            first.push(start.elapsed().as_secs_f64() * 1000.);
            write(&mut file, 10);
            let start = std::time::Instant::now();
            let grown = claude_code_conversations_tally_in(dir.path(), &[&id]).unwrap();
            again.push(start.elapsed().as_secs_f64() * 1000.);
            assert!(grown.tokens().total() > tally.tokens().total());
        }
        for (metric, samples) in [("first_scan", &mut first), ("rescan", &mut again)] {
            samples.sort_by(f64::total_cmp);
            eprintln!(
                "PERF scenario=token_tally metric={metric} unit=ms median={:.3} p95={:.3} min={:.3} n={}",
                samples[samples.len() / 2],
                samples[samples.len() - 1],
                samples[0],
                samples.len()
            );
        }
    }
}
