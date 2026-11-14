//! Logs when the main thread stops responding. The compositor drops a
//! client that leaves its events unread too long, and a stall can freeze
//! the window, so girard.log says when and for how long it was blocked.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::App;

/// How often the main thread checks in.
const BEAT: Duration = Duration::from_millis(250);
/// How often the watch looks.
const CHECK: Duration = Duration::from_millis(200);
/// A main thread silent for longer is blocked.
const THRESHOLD_MS: u64 = 1000;

static START: OnceLock<Instant> = OnceLock::new();
/// When the main thread last checked in, in ms since `START`.
static LAST_BEAT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Starts the main thread's heartbeat and the thread watching it.
pub fn start(cx: &mut App) {
    LAST_BEAT.store(now_ms(), Ordering::Relaxed);
    cx.spawn(async |cx| {
        loop {
            cx.background_executor().timer(BEAT).await;
            LAST_BEAT.store(now_ms(), Ordering::Relaxed);
        }
    })
    .detach();
    let spawned = std::thread::Builder::new()
        .name("stall-watch".into())
        .spawn(|| {
            let mut watch = Watch::default();
            loop {
                std::thread::sleep(CHECK);
                match watch.check(LAST_BEAT.load(Ordering::Relaxed), now_ms()) {
                    Some(Report::Blocked(ms)) => {
                        tracing::warn!("main thread blocked for {ms} ms")
                    }
                    Some(Report::Recovered(ms)) => {
                        tracing::warn!("main thread was blocked for {ms} ms")
                    }
                    None => {}
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("stall watch: {err}");
    }
}

#[derive(Debug, PartialEq)]
enum Report {
    /// Silent this long, and still.
    Blocked(u64),
    /// Back, after about this long.
    Recovered(u64),
}

/// Reports each stall once while it lasts (the app may not survive it),
/// and once more when it ends.
#[derive(Default)]
struct Watch {
    /// The last beat before the stall being reported.
    stalled_at: Option<u64>,
}

impl Watch {
    fn check(&mut self, last_beat: u64, now: u64) -> Option<Report> {
        match self.stalled_at {
            Some(at) if last_beat != at => {
                self.stalled_at = None;
                Some(Report::Recovered(last_beat.saturating_sub(at)))
            }
            Some(_) => None,
            None if now.saturating_sub(last_beat) > THRESHOLD_MS => {
                self.stalled_at = Some(last_beat);
                Some(Report::Blocked(now - last_beat))
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_pause_is_not_reported() {
        let mut watch = Watch::default();
        assert_eq!(watch.check(0, 250), None);
        assert_eq!(watch.check(0, THRESHOLD_MS), None);
        assert_eq!(watch.check(1000, 1100), None);
    }

    #[test]
    fn a_stall_is_reported_once_and_its_end_with_its_length() {
        let mut watch = Watch::default();
        assert_eq!(watch.check(500, 1600), Some(Report::Blocked(1100)));
        assert_eq!(watch.check(500, 3000), None);
        assert_eq!(watch.check(500, 9000), None);
        assert_eq!(watch.check(9100, 9200), Some(Report::Recovered(8600)));
        assert_eq!(watch.check(9100, 9300), None);
        // The next stall is reported again.
        assert_eq!(watch.check(9350, 10_400), Some(Report::Blocked(1050)));
    }
}
