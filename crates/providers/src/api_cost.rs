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

use anyhow::{Context as _, Result};
use chrono::{DateTime, Datelike as _, Local, TimeZone as _, Utc};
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

/// The price list, from memory, the cache file, or the web.
pub async fn prices() -> Result<Arc<Prices>> {
    static MEMORY: Mutex<Option<(SystemTime, Arc<Prices>)>> = Mutex::new(None);
    if let Some((at, prices)) = MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        && at.elapsed().unwrap_or_default() < PRICES_MAX_AGE
    {
        return Ok(prices);
    }
    let cache = CACHE_DIR.get().map(|d| d.join("api-prices.json"));
    let cached = cache.as_ref().and_then(|path| {
        let age = std::fs::metadata(path)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        Some((age, std::fs::read(path).ok()?))
    });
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
    let prices = Arc::new(Prices::parse(&bytes)?);
    *MEMORY.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((SystemTime::now(), prices.clone()));
    Ok(prices)
}

async fn fetch_prices() -> Result<Vec<u8>> {
    Ok(reqwest::Client::new()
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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TokenCount {
    /// Uncached input.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
}

impl TokenCount {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write + self.cache_write_1h
    }

    fn add(&mut self, other: TokenCount) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.cache_write_1h += other.cache_write_1h;
    }

    fn cost(&self, p: ModelPrice) -> f64 {
        self.input as f64 * p.input
            + self.output as f64 * p.output
            + self.cache_read as f64 * p.cache_read
            + self.cache_write as f64 * p.cache_write
            + self.cache_write_1h as f64 * p.cache_write_1h
    }
}

/// Tokens by model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally(pub BTreeMap<String, TokenCount>);

impl Tally {
    pub fn add(&mut self, model: &str, tokens: TokenCount) {
        self.0.entry(model.to_string()).or_default().add(tokens);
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

fn home(var: &str, default: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(default)))
}

/// Claude Code's token use since `since`, from its transcripts. Messages are
/// logged once per content block, so each is counted once by id.
pub fn claude_code_tally(since: DateTime<Utc>) -> Tally {
    let mut files = Vec::new();
    if let Some(dir) = home("CLAUDE_CONFIG_DIR", ".claude") {
        logs_since(&dir.join("projects"), since, &mut files);
    }
    let mut seen = HashSet::new();
    let mut tally = Tally::default();
    for file in files {
        for v in lines(&file) {
            if v["type"] != "assistant" || timestamp(&v).is_none_or(|t| t < since) {
                continue;
            }
            let m = &v["message"];
            let (Some(model), Some(u)) = (m["model"].as_str(), m["usage"].as_object()) else {
                continue;
            };
            if model.starts_with('<') {
                continue;
            }
            let id = format!(
                "{}:{}",
                m["id"].as_str().unwrap_or_default(),
                v["requestId"].as_str().unwrap_or_default()
            );
            if !seen.insert(id) {
                continue;
            }
            let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or_default();
            let write_1h = m["usage"]["cache_creation"]["ephemeral_1h_input_tokens"]
                .as_u64()
                .unwrap_or_default();
            tally.add(
                model,
                TokenCount {
                    input: n("input_tokens"),
                    output: n("output_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    cache_write: n("cache_creation_input_tokens").saturating_sub(write_1h),
                    cache_write_1h: write_1h,
                },
            );
        }
    }
    tally
}

/// Codex's token use since `since`, from its session logs: the growth of
/// each session's running total, under the model of the turn it's in.
pub fn codex_tally(since: DateTime<Utc>) -> Tally {
    let mut files = Vec::new();
    if let Some(dir) = home("CODEX_HOME", ".codex") {
        logs_since(&dir.join("sessions"), since, &mut files);
    }
    let mut tally = Tally::default();
    for file in files {
        let mut model = String::from("unknown");
        let mut last = TokenCount::default();
        for v in lines(&file) {
            let p = &v["payload"];
            match v["type"].as_str() {
                Some("turn_context") => {
                    if let Some(m) = p["model"].as_str() {
                        model = m.to_string();
                    }
                }
                Some("event_msg") if p["type"] == "token_count" => {
                    let t = &p["info"]["total_token_usage"];
                    if t.is_null() {
                        continue;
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
                    let delta = TokenCount {
                        input: total.input.saturating_sub(last.input),
                        output: total.output.saturating_sub(last.output),
                        cache_read: total.cache_read.saturating_sub(last.cache_read),
                        cache_write: total.cache_write.saturating_sub(last.cache_write),
                        cache_write_1h: 0,
                    };
                    last = total;
                    if timestamp(&v).is_some_and(|t| t >= since) && delta.total() > 0 {
                        tally.add(&model, delta);
                    }
                }
                _ => {}
            }
        }
    }
    tally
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
}
