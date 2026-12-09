//! Token throughput. Each model response Girard watches stream becomes a
//! sample: its output tokens over the time from its first streamed token to
//! its end (the model's writing speed), and the wait for that first token.
//! Samples are kept in `girard.db` for Settings › Analytics › Speed. No UI
//! here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_core::HarnessKind;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Local, NaiveDate, Utc};
use rusqlite::{Connection, params};

use crate::app_analytics::{self, Range};

/// The samples' table in `girard.db`, made sure of once per process. It is
/// additive, so the archive's schema version stays and older builds still
/// read the archive.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS speed_samples (
    at TEXT NOT NULL,
    day TEXT NOT NULL,
    provider TEXT NOT NULL,
    provider_name TEXT NOT NULL,
    model TEXT NOT NULL,
    harness TEXT NOT NULL,
    output_tokens INTEGER NOT NULL,
    writing_ms INTEGER NOT NULL,
    first_token_ms INTEGER,
    per_turn INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS speed_samples_day ON speed_samples (day);
";

/// Fewer output tokens than this say little about speed.
pub const MIN_TOKENS: u64 = 16;
/// A response written faster than this was mostly buffered, not streamed.
pub const MIN_WRITING_MS: u64 = 250;
/// Faster than this is a measuring error, not a model.
pub const MAX_TOK_S: f64 = 2000.;

/// Whether `tokens` written over `writing_ms` make a sample worth keeping.
pub fn measurable(tokens: u64, writing_ms: u64) -> bool {
    tokens >= MIN_TOKENS
        && writing_ms >= MIN_WRITING_MS
        && tokens as f64 * 1000. / writing_ms as f64 <= MAX_TOK_S
}

/// One timed response, or one turn for harnesses that count tokens only
/// per turn.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeedSample {
    /// When the response ended.
    pub at: DateTime<Utc>,
    /// Its local day then, which the ranges go by even after the time zone
    /// changes.
    pub day: NaiveDate,
    /// The provider's id: `claude`, `chatgpt`, `copilot`, `ollama`, or a
    /// Bedrock profile's or endpoint's.
    pub provider: String,
    /// Its name when the sample was taken, so a removed endpoint keeps one.
    /// Empty until the workspace fills it in.
    pub provider_name: String,
    pub model: String,
    pub harness: HarnessKind,
    pub output_tokens: u64,
    /// From the first streamed token to the end.
    pub writing_ms: u64,
    /// From the request to the first streamed token, when known.
    pub first_token_ms: Option<u64>,
    /// The sample covers a whole turn: the harness reported no per-response
    /// counts.
    pub per_turn: bool,
}

impl SpeedSample {
    pub fn tok_s(&self) -> f64 {
        self.output_tokens as f64 * 1000. / self.writing_ms.max(1) as f64
    }

    /// The local day of `at`, for a new sample.
    pub fn local_day(at: DateTime<Utc>) -> NaiveDate {
        at.with_timezone(&Local).date_naive()
    }
}

/// Bumped whenever samples are saved, so views know to count again.
static REVISION: AtomicU64 = AtomicU64::new(0);

/// The samples' revision: it changes when samples are saved.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

/// The database paths whose table this process made sure of.
static READY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A connection to the database at `path`. The first one in a process
/// runs the archive's migration and creates the table; later ones only open.
fn connect_at(path: &Path) -> Result<Connection> {
    let mut ready = READY.lock().unwrap_or_else(|e| e.into_inner());
    if !ready.iter().any(|p| p == path) {
        let conn = crate::archive::open_at(path)?;
        conn.execute_batch(SCHEMA)?;
        ready.push(path.to_path_buf());
        return Ok(conn);
    }
    drop(ready);
    let conn = Connection::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

/// Runs `f` on a connection; on failure the table is made sure of again
/// next time, in case the database was removed meanwhile.
fn with_connection<T>(f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    let path = crate::archive::path();
    let result = connect_at(&path).and_then(|mut conn| f(&mut conn));
    if result.is_err() {
        READY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|p| p != &path);
    }
    result
}

/// Saves `samples` in one transaction.
pub fn record(samples: &[SpeedSample]) -> Result<()> {
    if samples.is_empty() {
        return Ok(());
    }
    with_connection(|conn| insert(conn, samples))?;
    REVISION.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

fn insert(conn: &mut Connection, samples: &[SpeedSample]) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO speed_samples (at, day, provider, provider_name, model, harness,
                 output_tokens, writing_ms, first_token_ms, per_turn)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for s in samples {
            insert.execute(params![
                s.at.to_rfc3339(),
                s.day.to_string(),
                s.provider,
                s.provider_name,
                s.model,
                s.harness.id(),
                s.output_tokens as i64,
                s.writing_ms as i64,
                s.first_token_ms.map(|ms| ms as i64),
                s.per_turn,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The samples from `since` on (all of them for `None`), oldest first.
pub fn load_since(since: Option<NaiveDate>) -> Result<Vec<SpeedSample>> {
    with_connection(|conn| select(conn, since))
}

fn select(conn: &mut Connection, since: Option<NaiveDate>) -> Result<Vec<SpeedSample>> {
    let since = since.map(|d| d.to_string()).unwrap_or_default();
    let mut query = conn.prepare(
        "SELECT at, provider, provider_name, model, harness, output_tokens, writing_ms,
             first_token_ms, per_turn, day
         FROM speed_samples WHERE day >= ?1 ORDER BY at",
    )?;
    let rows = query.query_map(params![since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, Option<i64>>(7)?,
            r.get::<_, bool>(8)?,
            r.get::<_, String>(9)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (at, provider, provider_name, model, harness, output, writing, first, per_turn, day) =
            row?;
        // A harness this build doesn't know is skipped, not an error.
        let Some(harness) = HarnessKind::from_id(&harness) else {
            continue;
        };
        out.push(SpeedSample {
            at: DateTime::parse_from_rfc3339(&at)
                .with_context(|| format!("Bad sample time {at}"))?
                .with_timezone(&Utc),
            day: day
                .parse()
                .with_context(|| format!("Bad sample day {day}"))?,
            provider,
            provider_name,
            model,
            harness,
            output_tokens: output.max(0) as u64,
            writing_ms: writing.max(0) as u64,
            first_token_ms: first.map(|ms| ms.max(0) as u64),
            per_turn,
        });
    }
    Ok(out)
}

/// The first day whose samples [`compute`] reads for `range`: the range's
/// own and the same length before it, for the change since.
pub fn load_from(range: Range, today: NaiveDate) -> Option<NaiveDate> {
    let since = range.since(today)?;
    Some(since - chrono::Days::new(range.days()?))
}

/// How many models the chart draws, one per category color.
pub const CHARTED: usize = 6;
/// A model needs this many responses in the range to be charted.
const MIN_CHARTED_RESPONSES: usize = 5;
/// A bar needs this many samples for its median to be drawn.
const MIN_BUCKET_SAMPLES: usize = 3;

/// A provider's model over the range.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelSpeed {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
    pub harnesses: Vec<HarnessKind>,
    /// Tokens per second.
    pub median: f64,
    pub p10: f64,
    pub p90: f64,
    pub first_token_ms: Option<u64>,
    pub responses: usize,
    /// The harnesses some of whose samples are whole turns, as they
    /// reported no per-response counts.
    pub per_turn: Vec<HarnessKind>,
    /// The median per chart bucket, `None` with too few samples.
    pub buckets: Vec<Option<f64>>,
    /// The median over the same length of time before the range.
    pub prior_median: Option<f64>,
    /// Its index into the category colors, when charted.
    pub color: Option<usize>,
}

impl ModelSpeed {
    /// The change from the prior median, as a fraction.
    pub fn change(&self) -> Option<f64> {
        let prior = self.prior_median?;
        (prior > 0.).then(|| self.median / prior - 1.)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeedAnalytics {
    pub range: Range,
    /// Each bucket's first day, oldest first.
    pub starts: Vec<NaiveDate>,
    /// 1, or 7 when each bucket is a week.
    pub bucket_days: u32,
    /// Fastest first.
    pub models: Vec<ModelSpeed>,
    /// Over every sample in the range.
    pub median: Option<f64>,
    pub first_token_ms: Option<u64>,
    pub responses: usize,
}

impl SpeedAnalytics {
    pub fn is_empty(&self) -> bool {
        self.responses == 0
    }

    /// The charted models, in their color order.
    pub fn charted(&self) -> impl Iterator<Item = &ModelSpeed> {
        let mut charted: Vec<&ModelSpeed> =
            self.models.iter().filter(|m| m.color.is_some()).collect();
        charted.sort_by_key(|m| m.color);
        charted.into_iter()
    }
}

/// The median of `values`, sorted ascending.
fn median(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2]),
        _ => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.),
    }
}

/// The nearest-rank `p` percentile of `sorted`, ascending.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

fn sorted(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    v
}

fn median_ms(values: impl Iterator<Item = u64>) -> Option<u64> {
    median(&sorted(values.map(|ms| ms as f64))).map(|ms| ms.round() as u64)
}

/// The speed of each provider's models over `range`, from `samples` that
/// reach back to [`load_from`].
pub fn compute(samples: &[SpeedSample], range: Range, today: NaiveDate) -> SpeedAnalytics {
    let since = range.since(today);
    let in_range: Vec<&SpeedSample> = samples
        .iter()
        .filter(|s| since.is_none_or(|since| s.day >= since) && s.day <= today)
        .collect();
    let prior_from = load_from(range, today);
    let prior: Vec<&SpeedSample> = match (prior_from, since) {
        (Some(from), Some(since)) => samples
            .iter()
            .filter(|s| s.day >= from && s.day < since)
            .collect(),
        _ => Vec::new(),
    };
    let (starts, bucket_days) =
        app_analytics::bucket_starts(range, today, in_range.iter().map(|s| s.day).min());
    let first = starts[0];

    let mut groups: BTreeMap<(&str, &str), Vec<&SpeedSample>> = BTreeMap::new();
    for s in &in_range {
        groups
            .entry((s.provider.as_str(), s.model.as_str()))
            .or_default()
            .push(s);
    }
    let mut models: Vec<ModelSpeed> = groups
        .into_iter()
        .map(|((provider, model), group)| {
            let speeds = sorted(group.iter().map(|s| s.tok_s()));
            let mut per_bucket: Vec<Vec<f64>> = vec![Vec::new(); starts.len()];
            for s in &group {
                let ix = (s.day - first).num_days() / bucket_days as i64;
                if let Some(b) = usize::try_from(ix)
                    .ok()
                    .and_then(|ix| per_bucket.get_mut(ix))
                {
                    b.push(s.tok_s());
                }
            }
            let buckets = per_bucket
                .into_iter()
                .map(|b| {
                    (b.len() >= MIN_BUCKET_SAMPLES)
                        .then(|| median(&sorted(b.into_iter())))
                        .flatten()
                })
                .collect();
            let prior_median = median(&sorted(
                prior
                    .iter()
                    .filter(|s| s.provider == provider && s.model == model)
                    .map(|s| s.tok_s()),
            ));
            let mut harnesses: Vec<HarnessKind> = Vec::new();
            for s in &group {
                if !harnesses.contains(&s.harness) {
                    harnesses.push(s.harness);
                }
            }
            // The latest name the provider went by.
            let provider_name = group
                .iter()
                .rev()
                .map(|s| s.provider_name.as_str())
                .find(|n| !n.is_empty())
                .unwrap_or(provider)
                .to_string();
            ModelSpeed {
                provider: provider.to_string(),
                provider_name,
                model: model.to_string(),
                harnesses,
                median: median(&speeds).unwrap_or(0.),
                p10: percentile(&speeds, 0.1).unwrap_or(0.),
                p90: percentile(&speeds, 0.9).unwrap_or(0.),
                first_token_ms: median_ms(group.iter().filter_map(|s| s.first_token_ms)),
                responses: group.len(),
                per_turn: {
                    let mut per_turn: Vec<HarnessKind> = Vec::new();
                    for s in group.iter().filter(|s| s.per_turn) {
                        if !per_turn.contains(&s.harness) {
                            per_turn.push(s.harness);
                        }
                    }
                    per_turn
                },
                buckets,
                prior_median,
                color: None,
            }
        })
        .collect();
    models.sort_by(|a, b| {
        b.median
            .total_cmp(&a.median)
            .then(b.responses.cmp(&a.responses))
    });

    // The most used models with enough responses to draw get the chart's
    // colors, given in the table's order so the legend reads the same way.
    let mut by_use: Vec<usize> = (0..models.len())
        .filter(|ix| {
            // A model with no bucket to draw would only be a legend entry.
            models[*ix].responses >= MIN_CHARTED_RESPONSES
                && models[*ix].buckets.iter().any(Option::is_some)
        })
        .collect();
    by_use.sort_by(|a, b| models[*b].responses.cmp(&models[*a].responses));
    by_use.truncate(CHARTED);
    by_use.sort_unstable();
    for (color, ix) in by_use.into_iter().enumerate() {
        models[ix].color = Some(color);
    }

    SpeedAnalytics {
        range,
        starts,
        bucket_days,
        median: median(&sorted(in_range.iter().map(|s| s.tok_s()))),
        first_token_ms: median_ms(in_range.iter().filter_map(|s| s.first_token_ms)),
        responses: in_range.len(),
        models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike as _, TimeZone as _};

    fn at(day: NaiveDate) -> DateTime<Utc> {
        Local
            .from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
            .unwrap()
            .with_timezone(&Utc)
    }

    fn sample(day: NaiveDate, provider: &str, model: &str, tok_s: u64) -> SpeedSample {
        SpeedSample {
            at: at(day),
            day,
            provider: provider.into(),
            provider_name: provider.to_uppercase(),
            model: model.into(),
            harness: HarnessKind::ClaudeCode,
            output_tokens: tok_s * 2,
            writing_ms: 2_000,
            first_token_ms: Some(1_000),
            per_turn: false,
        }
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()
    }

    fn days_ago(n: u64) -> NaiveDate {
        today() - chrono::Days::new(n)
    }

    #[test]
    fn short_or_buffered_responses_are_not_measured() {
        assert!(measurable(100, 1_000));
        assert!(!measurable(15, 1_000));
        assert!(!measurable(100, 249));
        assert!(!measurable(10_000, 1_000));
    }

    #[test]
    fn percentiles_and_medians() {
        let v = sorted([5., 1., 4., 2., 3.].into_iter());
        assert_eq!(median(&v), Some(3.));
        assert_eq!(median(&[1., 2., 3., 4.]), Some(2.5));
        assert_eq!(percentile(&v, 0.1), Some(1.));
        assert_eq!(percentile(&v, 0.9), Some(5.));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn models_group_by_provider_and_sort_fastest_first() {
        let mut samples = Vec::new();
        for speed in [80, 90, 100] {
            samples.push(sample(days_ago(1), "claude", "sonnet", speed));
        }
        for speed in [70, 74, 78] {
            samples.push(sample(days_ago(1), "bedrock", "sonnet", speed));
        }
        samples.push(sample(days_ago(2), "claude", "haiku", 160));
        let a = compute(&samples, Range::Month, today());
        let rows: Vec<(&str, &str, f64)> = a
            .models
            .iter()
            .map(|m| (m.provider.as_str(), m.model.as_str(), m.median))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("claude", "haiku", 160.),
                ("claude", "sonnet", 90.),
                ("bedrock", "sonnet", 74.),
            ]
        );
        assert_eq!(a.responses, 7);
        assert_eq!(a.median, Some(80.));
        assert_eq!(a.first_token_ms, Some(1_000));
        assert_eq!(a.models[1].provider_name, "CLAUDE");
        assert_eq!(a.models[1].p10, 80.);
        assert_eq!(a.models[1].p90, 100.);
    }

    #[test]
    fn buckets_need_three_samples() {
        let samples: Vec<SpeedSample> = [80, 90, 100]
            .into_iter()
            .map(|s| sample(today(), "claude", "opus", s))
            .chain([sample(days_ago(1), "claude", "opus", 50)])
            .collect();
        let a = compute(&samples, Range::Week, today());
        assert_eq!(a.starts.len(), 7);
        assert_eq!(a.bucket_days, 1);
        let opus = &a.models[0];
        assert_eq!(opus.buckets[6], Some(90.));
        assert_eq!(opus.buckets[5], None);
    }

    #[test]
    fn all_time_buckets_are_weeks_from_monday() {
        let samples = vec![sample(days_ago(20), "claude", "opus", 60)];
        let a = compute(&samples, Range::All, today());
        assert_eq!(a.bucket_days, 7);
        assert_eq!(
            a.starts[0].weekday(),
            chrono::Weekday::Mon,
            "{:?}",
            a.starts
        );
        assert!(a.models[0].prior_median.is_none());
    }

    #[test]
    fn the_change_compares_with_the_window_before() {
        let samples = vec![
            sample(days_ago(10), "claude", "opus", 100),
            sample(days_ago(1), "claude", "opus", 90),
            // Before the prior window: ignored.
            sample(days_ago(20), "claude", "opus", 10),
        ];
        let a = compute(&samples, Range::Week, today());
        assert_eq!(a.responses, 1);
        let opus = &a.models[0];
        assert_eq!(opus.prior_median, Some(100.));
        assert!((opus.change().unwrap() + 0.1).abs() < 1e-9);
        assert_eq!(load_from(Range::Week, today()), Some(days_ago(13)));
    }

    #[test]
    fn the_most_used_models_get_colors_in_table_order() {
        let mut samples = Vec::new();
        // Eight models; the slowest two are the least used, one too little.
        for (i, n) in [9, 9, 9, 9, 9, 9, 6, 4].into_iter().enumerate() {
            for _ in 0..n {
                samples.push(sample(today(), "p", &format!("m{i}"), 200 - 10 * i as u64));
            }
        }
        let a = compute(&samples, Range::Week, today());
        let colors: Vec<Option<usize>> = a.models.iter().map(|m| m.color).collect();
        assert_eq!(
            colors,
            vec![
                Some(0),
                Some(1),
                Some(2),
                Some(3),
                Some(4),
                Some(5),
                None,
                None
            ]
        );
        assert_eq!(a.charted().count(), CHARTED);
    }

    #[test]
    fn samples_round_trip_through_the_database() {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().to_path_buf());
        assert!(load_since(None).unwrap().is_empty());
        let mut old = sample(days_ago(40), "claude", "opus", 60);
        old.first_token_ms = None;
        let mut new = sample(days_ago(1), "copilot", "gpt-5-mini", 120);
        new.harness = HarnessKind::CopilotCli;
        new.per_turn = true;
        record(&[old.clone(), new.clone()]).unwrap();
        assert_eq!(load_since(None).unwrap(), vec![old, new.clone()]);
        assert_eq!(load_since(Some(days_ago(30))).unwrap(), vec![new]);
    }

    #[test]
    fn an_existing_archive_gains_the_table_without_a_new_version() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("girard.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        drop(conn);
        let conn = connect_at(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM speed_samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        // Later connections only open it.
        let conn = connect_at(&path).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM speed_samples", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn ranges_go_by_the_day_a_sample_was_taken() {
        // Taken late on the 1st in another time zone: it counts for the 1st
        // wherever Girard runs now.
        let mut s = sample(days_ago(6), "claude", "opus", 60);
        s.at = at(days_ago(7)) + chrono::Duration::hours(11);
        let a = compute(&[s], Range::Week, today());
        assert_eq!(a.responses, 1);
    }
}
