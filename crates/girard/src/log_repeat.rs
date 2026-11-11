//! Collapses a flood of one log line. A library that logs the same error
//! in a loop (Wayland's, once its connection broke: 40 MB a second) would
//! otherwise rotate away everything that led up to it.

use std::{
    io::{self, Write},
    sync::{Mutex, PoisonError},
};

use tracing_subscriber::fmt::MakeWriter;

/// Copies of one line written before the rest are counted instead.
const KEEP: u32 = 10;
/// Dropped copies between notes that the flood goes on.
const NOTE_EVERY: u64 = 10_000;

/// Wraps a `tracing_subscriber` writer, dropping repeats of a line past
/// [`KEEP`] and noting how many went.
pub struct Collapse<M> {
    inner: M,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The last line, without its timestamp.
    last: Vec<u8>,
    /// Copies of `last` written.
    written: u32,
    /// Copies of `last` dropped since the last note.
    dropped: u64,
}

impl<M> Collapse<M> {
    pub fn new(inner: M) -> Self {
        Self {
            inner,
            state: Mutex::new(State::default()),
        }
    }
}

/// One event's output: `fmt` writes each event to a writer of its own.
pub struct Event<'a, M: MakeWriter<'a>> {
    collapse: &'a Collapse<M>,
    buf: Vec<u8>,
}

impl<'a, M: MakeWriter<'a> + 'a> MakeWriter<'a> for Collapse<M> {
    type Writer = Event<'a, M>;

    fn make_writer(&'a self) -> Self::Writer {
        Event {
            collapse: self,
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
        let collapse = self.collapse;
        let mut state = collapse
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        let key = without_timestamp(&self.buf);
        if key == state.last.as_slice() {
            if state.written < KEEP {
                state.written += 1;
                out.extend_from_slice(&self.buf);
            } else {
                state.dropped += 1;
                if state.dropped >= NOTE_EVERY {
                    out.extend_from_slice(note(state.dropped).as_bytes());
                    state.dropped = 0;
                }
            }
        } else {
            if state.dropped > 0 {
                out.extend_from_slice(note(state.dropped).as_bytes());
            }
            state.last = key.to_vec();
            state.written = 1;
            state.dropped = 0;
            out.extend_from_slice(&self.buf);
        }
        if !out.is_empty() {
            // Written under the lock, so a note stays before the next line.
            let _ = collapse.inner.make_writer().write_all(&out);
        }
    }
}

/// The line past its first field, the timestamp, which every copy changes.
fn without_timestamp(line: &[u8]) -> &[u8] {
    line.iter()
        .position(|&b| b == b' ')
        .map_or(line, |space| &line[space..])
}

fn note(dropped: u64) -> String {
    format!(
        "{}  WARN girard::log_repeat: the line before repeated {dropped} more times\n",
        chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ"),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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
        assert_eq!(lines.len(), 1 + KEEP as usize + 2, "{lines:#?}");
        assert!(lines[KEEP as usize + 1].ends_with("repeated 990 more times"));
        assert_eq!(lines.last().unwrap(), "t9  INFO girard: after");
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
    fn keeps_lines_that_alternate() {
        let captured = Captured::default();
        let collapse = Collapse::new(captured.clone());
        for i in 0..100 {
            let line = if i % 2 == 0 { "a" } else { "b" };
            log(&collapse, &format!("t{i} INFO girard: {line}\n"));
        }
        assert_eq!(lines(&captured).len(), 100);
    }
}
