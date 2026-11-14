//! Logs when the main thread stops responding. The compositor drops a
//! client that leaves its events unread too long, and a stall can freeze
//! the window, so girard.log says when and for how long it was blocked.
//!
//! The main thread beats once a second; a beat that comes late measures
//! the stall itself. A thread looks once a second too, to log a stall
//! while it lasts, in case the app doesn't survive it. Two wakeups a
//! second in all, on a clock that stops while the computer sleeps.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::App;

/// How often the main thread checks in.
const BEAT_MS: u64 = 1000;
/// How often the watch looks.
const CHECK: Duration = Duration::from_secs(1);
/// A beat later than this was held up by a blocked main thread.
const THRESHOLD_MS: u64 = 1000;

/// When the main thread last checked in, in ms of [`now_ms`].
static LAST_BEAT: AtomicU64 = AtomicU64::new(0);

/// Starts the main thread's heartbeat and the thread watching it.
pub fn start(cx: &mut App) {
    LAST_BEAT.store(now_ms(), Ordering::Relaxed);
    cx.spawn(async |cx| {
        loop {
            let before = now_ms();
            cx.background_executor()
                .timer(Duration::from_millis(BEAT_MS))
                .await;
            let now = now_ms();
            LAST_BEAT.store(now, Ordering::Relaxed);
            if let Some(ms) = stall(before, now) {
                tracing::warn!("main thread was blocked for {ms} ms");
            }
        }
    })
    .detach();
    let spawned = std::thread::Builder::new()
        .name("stall-watch".into())
        .spawn(|| {
            let mut watch = Watch::default();
            loop {
                std::thread::sleep(CHECK);
                if let Some(ms) = watch.check(LAST_BEAT.load(Ordering::Relaxed), now_ms()) {
                    tracing::warn!("main thread blocked for {ms} ms so far");
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("stall watch: {err}");
    }
}

/// How long the main thread was blocked, when a beat timed at `before`
/// came at `now`: how late it came. Up to the timer's own slack, the main
/// thread was busy from when the beat was due.
fn stall(before: u64, now: u64) -> Option<u64> {
    let late = now.saturating_sub(before).saturating_sub(BEAT_MS);
    (late > THRESHOLD_MS).then_some(late)
}

/// Reports each stall once while it lasts; the beat that ends it reports
/// its length.
#[derive(Default)]
struct Watch {
    /// The last beat before the stall reported.
    reported: Option<u64>,
}

impl Watch {
    fn check(&mut self, last_beat: u64, now: u64) -> Option<u64> {
        if self.reported == Some(last_beat) {
            return None;
        }
        self.reported = None;
        let late = stall(last_beat, now)?;
        self.reported = Some(last_beat);
        Some(late)
    }
}

/// Milliseconds on a clock that doesn't count the computer's sleep, which
/// would look like a stall. Linux's and macOS's `Instant` already doesn't;
/// Windows' does.
#[cfg(not(windows))]
fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

#[cfg(windows)]
fn now_ms() -> u64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
    }
    let mut time = 0u64;
    // In 100 ns units, without the time spent asleep or hibernating.
    unsafe { QueryUnbiasedInterruptTime(&mut time) };
    time / 10_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_is_how_late_the_beat_came() {
        assert_eq!(stall(0, BEAT_MS + 20), None);
        assert_eq!(stall(0, BEAT_MS + THRESHOLD_MS), None);
        // An 1800 ms block: the beat comes 1800 ms after it was due.
        assert_eq!(stall(500, 500 + BEAT_MS + 1800), Some(1800));
    }

    #[test]
    fn a_lasting_stall_is_reported_once() {
        let mut watch = Watch::default();
        assert_eq!(watch.check(0, BEAT_MS + 500), None);
        assert_eq!(watch.check(0, BEAT_MS + 1500), Some(1500));
        assert_eq!(watch.check(0, BEAT_MS + 9000), None);
        // The main thread is back, then stalls again.
        assert_eq!(watch.check(9100, 9200), None);
        assert_eq!(watch.check(9100, 9100 + BEAT_MS + 1200), Some(1200));
    }

    #[test]
    fn the_clock_runs() {
        let before = now_ms();
        std::thread::sleep(Duration::from_millis(20));
        assert!(now_ms() >= before + 15);
    }
}
