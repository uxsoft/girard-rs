//! Collapses a flood of log lines. A library that logs the same errors in a
//! loop (Wayland's, once its connection broke: 40 MB a second) would
//! otherwise rotate away everything that led up to it.

use std::{
    io::{self, Write},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use tracing_subscriber::fmt::MakeWriter;

/// Copies of one line written before the rest are counted instead.
const KEEP: u32 = 10;
/// Recent lines told apart, so a flood of a few alternating lines (or one
/// interleaved with other threads' logging) collapses too.
const RECENT: usize = 8;
/// Dropped copies between notes that the flood goes on.
const NOTE_EVERY: u64 = 10_000;
/// A line's dropped copies are noted at least this often while it repeats.
const NOTE_AFTER: Duration = Duration::from_secs(60);
/// A line not seen for this long starts over: occasional repeats are kept.
const FORGET_AFTER: Duration = Duration::from_secs(600);
/// How much of a repeated line its note quotes.
const QUOTE: usize = 160;

/// Every [`Collapse`], for [`flush_all`].
static ALL: Mutex<Vec<Arc<dyn Flush>>> = Mutex::new(Vec::new());

/// Notes the copies every [`Collapse`] dropped and hasn't noted yet; call
/// when quitting or crashing, so a flood that runs to the end still shows
/// how big it was.
pub fn flush_all() {
    // `try_lock`: a crash can come from inside the logging itself.
    let Ok(all) = ALL.try_lock() else {
        return;
    };
    for collapse in all.iter() {
        collapse.flush_notes();
    }
}

trait Flush: Send + Sync {
    fn flush_notes(&self);
}

/// Wraps a `tracing_subscriber` writer, dropping repeats of a recent line
/// past [`KEEP`] and noting how many went.
pub struct Collapse<M>(Arc<Shared<M>>);

struct Shared<M> {
    inner: M,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Recent lines, the most recent last.
    recent: Vec<Entry>,
}

struct Entry {
    /// The line without its timestamp.
    key: Vec<u8>,
    /// Copies written.
    written: u32,
    /// Copies dropped since the last note.
    dropped: u64,
    seen: Instant,
    noted: Instant,
}

impl<M> Collapse<M>
where
    M: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    pub fn new(inner: M) -> Self {
        let shared = Arc::new(Shared {
            inner,
            state: Mutex::new(State::default()),
        });
        ALL.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(shared.clone());
        Self(shared)
    }
}

impl<M> Flush for Shared<M>
where
    M: for<'a> MakeWriter<'a> + Send + Sync,
{
    fn flush_notes(&self) {
        let Ok(mut state) = self.state.try_lock() else {
            return;
        };
        let out = state.flush(Instant::now());
        drop(state);
        if !out.is_empty() {
            let _ = self.inner.make_writer().write_all(&out);
        }
    }
}

/// One event's output: `fmt` writes each event to a writer of its own.
pub struct Event<'a, M: MakeWriter<'a>> {
    shared: &'a Shared<M>,
    buf: Vec<u8>,
}

impl<'a, M: MakeWriter<'a> + 'a> MakeWriter<'a> for Collapse<M> {
    type Writer = Event<'a, M>;

    fn make_writer(&'a self) -> Self::Writer {
        Event {
            shared: &self.0,
            buf: Vec::new(),
        }
    }
}

impl<'a, M: MakeWriter<'a>> Write for Event<'a, M> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a, M: MakeWriter<'a>> Drop for Event<'a, M> {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let shared = self.shared;
        let out = shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .line(&self.buf, Instant::now());
        // Written outside the lock, so one thread's slow write doesn't hold
        // up every other thread's logging; lines of two threads may swap.
        if !out.is_empty() {
            let _ = shared.inner.make_writer().write_all(&out);
        }
    }
}

impl State {
    /// What to write for `line`, logged at `now`.
    fn line(&mut self, line: &[u8], now: Instant) -> Vec<u8> {
        let key = without_timestamp(line);
        let mut out = Vec::new();
        let found = self.recent.iter().position(|e| e.key == key);
        let ix = match found {
            Some(ix) if now.duration_since(self.recent[ix].seen) < FORGET_AFTER => ix,
            _ => {
                if let Some(ix) = found {
                    let old = self.recent.remove(ix);
                    note(&mut out, &old);
                } else if self.recent.len() >= RECENT {
                    let old = self.recent.remove(0);
                    note(&mut out, &old);
                }
                self.recent.push(Entry {
                    key: key.to_vec(),
                    written: 1,
                    dropped: 0,
                    seen: now,
                    noted: now,
                });
                out.extend_from_slice(line);
                return out;
            }
        };
        // The most recent goes last, so the least recent is evicted.
        let mut entry = self.recent.remove(ix);
        entry.seen = now;
        if entry.written < KEEP {
            entry.written += 1;
            out.extend_from_slice(line);
        } else {
            entry.dropped += 1;
            if entry.dropped >= NOTE_EVERY || now.duration_since(entry.noted) >= NOTE_AFTER {
                note(&mut out, &entry);
                entry.dropped = 0;
                entry.noted = now;
            }
        }
        self.recent.push(entry);
        out
    }

    /// Notes every line's dropped copies.
    fn flush(&mut self, now: Instant) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in &mut self.recent {
            note(&mut out, entry);
            entry.dropped = 0;
            entry.noted = now;
        }
        out
    }
}

/// The line past its first field, the timestamp, which every copy changes.
fn without_timestamp(line: &[u8]) -> &[u8] {
    line.iter()
        .position(|&b| b == b' ')
        .map_or(line, |space| &line[space..])
}

/// Appends a note of `entry`'s dropped copies, if any.
fn note(out: &mut Vec<u8>, entry: &Entry) {
    if entry.dropped == 0 {
        return;
    }
    let line = String::from_utf8_lossy(&entry.key);
    let line = line.trim().lines().next().unwrap_or_default();
    let quote: String = line.chars().take(QUOTE).collect();
    let more = if quote.len() < line.len() { "…" } else { "" };
    out.extend_from_slice(
        format!(
            "{}  WARN girard::log_repeat: repeated {} more times: {quote}{more}\n",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ"),
            entry.dropped,
        )
        .as_bytes(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Captured {
        type Writer = Captured;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    fn log(collapse: &Collapse<Captured>, line: &str) {
        collapse.make_writer().write_all(line.as_bytes()).unwrap();
    }

    fn lines(captured: &Captured) -> Vec<String> {
        String::from_utf8(captured.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The lines `state` writes for `lines`, logged at the given seconds.
    fn feed(state: &mut State, start: Instant, lines: &[(u64, &str)]) -> Vec<String> {
        let mut out = Vec::new();
        for (at, line) in lines {
            out.extend(state.line(line.as_bytes(), start + Duration::from_secs(*at)));
        }
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn collapses_a_flood_of_one_line() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        log(&collapse, "t0  INFO girard: before\n");
        for i in 0..1000 {
            log(
                &collapse,
                &format!("t{i} ERROR wayland: Protocol error 0\n"),
            );
        }
        log(&collapse, "t9  INFO girard: after\n");
        let lines = lines(&captured);
        assert_eq!(lines.len(), 1 + KEEP as usize + 1, "{lines:#?}");
        assert_eq!(lines.last().unwrap(), "t9  INFO girard: after");
    }

    #[test]
    fn flushing_notes_a_flood_that_ran_to_the_end() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        for i in 0..5000 {
            log(
                &collapse,
                &format!("t{i} ERROR wayland: Protocol error 0\n"),
            );
        }
        collapse.0.flush_notes();
        let lines = lines(&captured);
        assert_eq!(lines.len(), KEEP as usize + 1, "{lines:#?}");
        assert!(
            lines
                .last()
                .unwrap()
                .ends_with("repeated 4990 more times: ERROR wayland: Protocol error 0"),
            "{lines:#?}"
        );
        // Nothing is noted twice.
        collapse.0.flush_notes();
        assert_eq!(super::tests::lines(&captured).len(), KEEP as usize + 1);
    }

    #[test]
    fn notes_a_flood_that_goes_on() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        for i in 0..KEEP as u64 + 2 * NOTE_EVERY {
            log(
                &collapse,
                &format!("t{i} ERROR wayland: Protocol error 0\n"),
            );
        }
        let lines = lines(&captured);
        let notes = lines.iter().filter(|l| l.contains("repeated")).count();
        assert_eq!(notes, 2);
    }

    #[test]
    fn collapses_alternating_lines() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        for i in 0..1000 {
            let line = if i % 2 == 0 {
                "Protocol error"
            } else {
                "failed to dispatch"
            };
            log(&collapse, &format!("t{i} ERROR wayland: {line}\n"));
        }
        assert_eq!(lines(&captured).len(), 2 * KEEP as usize);
    }

    #[test]
    fn keeps_lines_that_vary() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        for i in 0..100 {
            log(
                &collapse,
                &format!("t{i} INFO girard: line {}\n", i % (RECENT + 1)),
            );
        }
        assert_eq!(lines(&captured).len(), 100);
    }

    #[test]
    fn notes_a_slow_flood_now_and_then() {
        let start = Instant::now();
        let mut state = State::default();
        let lines: Vec<(u64, &str)> = (0..KEEP as u64 + 70)
            .map(|s| (s, "t ERROR x: y\n"))
            .collect();
        let out = feed(&mut state, start, &lines);
        let notes: Vec<_> = out.iter().filter(|l| l.contains("repeated")).collect();
        assert_eq!(notes.len(), 1, "{out:#?}");
        assert!(notes[0].contains("repeated 51 more times"), "{notes:?}");
    }

    #[test]
    fn a_line_back_after_a_while_is_written_again() {
        let start = Instant::now();
        let mut state = State::default();
        let mut lines: Vec<(u64, &str)> = vec![(0, "t INFO x: y\n"); KEEP as usize + 5];
        lines.push((FORGET_AFTER.as_secs() + 1, "t INFO x: y\n"));
        let out = feed(&mut state, start, &lines);
        assert_eq!(out.len(), KEEP as usize + 2, "{out:#?}");
        assert!(out[KEEP as usize].contains("repeated 5 more times"));
        assert_eq!(out.last().unwrap(), "t INFO x: y");
    }
}
