//! Opt-in performance instrumentation, on with `GIRARD_PERF=1`: a startup
//! timeline, counts of renders and other work per second, timed spans and
//! resident memory, logged under the `girard::perf` target. Off, each helper is
//! one relaxed load.

use std::{
    collections::HashMap,
    sync::{
        LazyLock, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

static ENABLED: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
/// Milliseconds between the process starting and `main`, where known.
static PRE_MAIN: OnceLock<Option<f64>> = OnceLock::new();
static MARKS: Mutex<Vec<(&'static str, Duration, Option<String>)>> = Mutex::new(Vec::new());
static SPANS: LazyLock<Mutex<HashMap<&'static str, SpanStats>>> = LazyLock::new(Default::default);

/// Spans longer than this are logged one by one.
const SLOW_SPAN: Duration = Duration::from_millis(8);

/// Reads `GIRARD_PERF` and starts the reporter. `t0` is taken first thing in
/// `main`; call this once nothing else needs the process to itself.
pub fn init(t0: Instant) {
    START.set(t0).ok();
    let on = std::env::var_os("GIRARD_PERF").is_some_and(|v| !v.is_empty() && v != "0");
    if !on {
        return;
    }
    PRE_MAIN.set(pre_main_ms(t0)).ok();
    ENABLED.store(true, Relaxed);
    std::thread::Builder::new()
        .name("girard-perf".into())
        .spawn(report_loop)
        .ok();
}

#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Counts without the reporter, for benches.
#[cfg(test)]
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Relaxed);
}

// MARK: Startup timeline

/// Notes that startup reached `name`.
pub fn mark(name: &'static str) {
    if enabled() {
        push_mark(name, None);
    }
}

/// [`mark`] with details, built only when measuring.
pub fn mark_with(name: &'static str, detail: impl FnOnce() -> String) {
    if enabled() {
        push_mark(name, Some(detail()));
    }
}

fn push_mark(name: &'static str, detail: Option<String>) {
    let at = START.get().map_or(Duration::ZERO, Instant::elapsed);
    MARKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((name, at, detail));
}

/// Logs the startup timeline as one line, once the first frame is shown.
pub fn report_startup() {
    if !enabled() {
        return;
    }
    let marks = std::mem::take(&mut *MARKS.lock().unwrap_or_else(PoisonError::into_inner));
    let mut line = String::from("startup");
    if let Some(Some(ms)) = PRE_MAIN.get() {
        line.push_str(&format!(" pre_main={ms:.0}ms"));
    }
    for (name, at, detail) in marks {
        line.push_str(&format!(" {name}={:.1}ms", at.as_secs_f64() * 1000.));
        if let Some(detail) = detail {
            line.push_str(&format!(" ({detail})"));
        }
    }
    if let Some(rss) = rss_bytes() {
        line.push_str(&format!(" rss={}MB", rss >> 20));
    }
    tracing::info!(target: "girard::perf", "{line}");
}

/// The time from the process starting to `t0`: Linux records when it
/// started, in clock ticks since boot.
fn pre_main_ms(t0: Instant) -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        // Fields after the command name, which may hold spaces; starttime
        // is field 22, the 20th after it.
        let rest = &stat[stat.rfind(')')? + 2..];
        let ticks: f64 = rest.split(' ').nth(19)?.parse().ok()?;
        let uptime: f64 = std::fs::read_to_string("/proc/uptime")
            .ok()?
            .split(' ')
            .next()?
            .parse()
            .ok()?;
        // SAFETY: sysconf only reads a constant.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        let since_start = uptime - ticks / hz;
        Some(((since_start - t0.elapsed().as_secs_f64()) * 1000.).max(0.))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = t0;
        None
    }
}

// MARK: Counters

/// Work counted per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counter {
    WorkspaceRender,
    SidebarRender,
    SessionRender,
    CanvasRender,
    BoardRender,
    /// The workspace was notified (and bumped its revision).
    WorkspaceNotify,
    SessionSummary,
    SessionChanged,
    HarnessEvents,
    EventBatches,
    SessionSave,
    TranscriptLoad,
    TranscriptUnload,
}

pub const COUNTERS: usize = 13;

const NAMES: [&str; COUNTERS] = [
    "workspace_renders",
    "sidebar_renders",
    "session_renders",
    "canvas_renders",
    "board_renders",
    "workspace_notifies",
    "summaries",
    "session_changed",
    "events",
    "event_batches",
    "saves",
    "transcript_loads",
    "transcript_unloads",
];

static COUNTS: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];

#[inline]
pub fn count(counter: Counter) {
    if enabled() {
        COUNTS[counter as usize].fetch_add(1, Relaxed);
    }
}

/// The counts since the last call, which resets them.
pub fn take_counts() -> Counts {
    Counts(std::array::from_fn(|ix| COUNTS[ix].swap(0, Relaxed)))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Counts(pub [u64; COUNTERS]);

impl Counts {
    #[cfg(test)]
    pub fn get(&self, counter: Counter) -> u64 {
        self.0[counter as usize]
    }

    fn is_empty(&self) -> bool {
        self.0.iter().all(|n| *n == 0)
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let mut first = true;
        for (name, n) in NAMES.iter().zip(self.0) {
            if n == 0 {
                continue;
            }
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            write!(f, "{name}={n}")?;
        }
        Ok(())
    }
}

// MARK: Spans

#[derive(Clone, Copy, Debug, Default)]
pub struct SpanStats {
    pub count: u64,
    pub total: Duration,
    pub max: Duration,
}

/// Times its scope while measuring; see [`span`].
#[must_use]
pub struct Span {
    name: &'static str,
    start: Option<Instant>,
}

/// Times the enclosing scope under `name`.
#[inline]
pub fn span(name: &'static str) -> Span {
    Span {
        name,
        start: enabled().then(Instant::now),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(start) = self.start else {
            return;
        };
        let took = start.elapsed();
        let mut spans = SPANS.lock().unwrap_or_else(PoisonError::into_inner);
        let stats = spans.entry(self.name).or_default();
        stats.count += 1;
        stats.total += took;
        stats.max = stats.max.max(took);
        drop(spans);
        if took >= SLOW_SPAN {
            tracing::debug!(target: "girard::perf", "{} took {:.1}ms", self.name, ms(took));
        }
    }
}

/// The spans recorded since the last call, which clears them.
pub fn take_spans() -> Vec<(&'static str, SpanStats)> {
    let mut spans: Vec<_> =
        std::mem::take(&mut *SPANS.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .collect();
    spans.sort_by_key(|(_, s)| std::cmp::Reverse(s.total));
    spans
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

// MARK: Memory

/// The process's resident memory.
pub fn rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = statm.split(' ').nth(1)?.parse().ok()?;
        // SAFETY: sysconf only reads a constant.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Some(pages * page.max(0) as u64)
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: the buffer is a proc_taskinfo of the size passed.
        let got = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTASKINFO,
                0,
                (&mut info as *mut libc::proc_taskinfo).cast(),
                size,
            )
        };
        (got == size).then_some(info.pti_resident_size)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

// MARK: Reporter

fn report_loop() {
    let mut last_rss = 0u64;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let counts = take_counts();
        let spans = take_spans();
        let rss = rss_bytes().unwrap_or(0);
        let rss_moved = rss.abs_diff(last_rss) >= 1 << 20;
        if counts.is_empty() && spans.is_empty() && !rss_moved {
            continue;
        }
        last_rss = rss;
        tracing::info!(target: "girard::perf", "per_second {counts} rss={}MB", rss >> 20);
        if !spans.is_empty() {
            let line: Vec<String> = spans
                .iter()
                .map(|(name, s)| {
                    format!(
                        "{name}={}x/{:.1}ms/max{:.1}ms",
                        s.count,
                        ms(s.total),
                        ms(s.max)
                    )
                })
                .collect();
            tracing::info!(target: "girard::perf", "spans {}", line.join(" "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_print_only_what_happened() {
        let mut counts = Counts::default();
        counts.0[Counter::SessionRender as usize] = 3;
        counts.0[Counter::SessionSave as usize] = 1;
        assert_eq!(counts.to_string(), "session_renders=3 saves=1");
        assert_eq!(NAMES.len(), Counter::TranscriptUnload as usize + 1);
    }

    #[test]
    fn resident_memory_is_known_here() {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(rss_bytes().is_some_and(|b| b > 0));
        }
    }
}
