//! Keeps Girard's log in `logs/girard.log` in the data directory as well as
//! on stderr, so a run that ended without a panic (killed for memory, say)
//! still leaves something to read. The file is rotated by size.

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use crate::store;

/// The log is rotated once it grows past this.
const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Rotated logs kept besides the current one (`girard.log.1` …).
const KEEP: usize = 3;

pub fn path() -> PathBuf {
    store::data_dir().join("logs").join("girard.log")
}

/// The log file, as a `tracing_subscriber` writer.
pub struct LogFile {
    state: Mutex<State>,
}

struct State {
    path: PathBuf,
    file: File,
    len: u64,
    /// Writes since the file was last checked for.
    unchecked: u32,
}

/// How many writes go by between checks that the file is still there.
const CHECK_EVERY: u32 = 1000;

impl LogFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = append(path)?;
        let len = file.metadata().map_or(0, |m| m.len());
        Ok(Self {
            state: Mutex::new(State {
                path: path.to_path_buf(),
                file,
                len,
                unchecked: 0,
            }),
        })
    }
}

fn append(path: &Path) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn rotated(path: &Path, n: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

impl State {
    /// Moves `girard.log` to `girard.log.1` (and so on) and starts afresh.
    /// A log removed meanwhile is just started again.
    fn rotate(&mut self) -> io::Result<()> {
        for n in (1..KEEP).rev() {
            let from = rotated(&self.path, n);
            if from.exists() {
                std::fs::rename(&from, rotated(&self.path, n + 1))?;
            }
        }
        match std::fs::rename(&self.path, rotated(&self.path, 1)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        self.reopen()
    }

    fn reopen(&mut self) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        self.file = append(&self.path)?;
        self.len = 0;
        self.unchecked = 0;
        Ok(())
    }

    /// Starts the file again when it was deleted or moved away, now and
    /// then, so the log doesn't go on into a file no one can see.
    fn check_present(&mut self) {
        self.unchecked += 1;
        if self.unchecked < CHECK_EVERY {
            return;
        }
        self.unchecked = 0;
        if !self.path.exists()
            && let Err(err) = self.reopen()
        {
            eprintln!("could not reopen the log: {err}");
        }
    }
}

impl Write for &LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.len > MAX_BYTES
            && let Err(err) = state.rotate()
        {
            eprintln!("could not rotate the log: {err}");
            state.len = 0;
        }
        state.check_present();
        let n = state.file.write(buf)?;
        state.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .file
            .flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFile {
    type Writer = &'a LogFile;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_past_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("girard.log");
        let log = LogFile::open(&path).unwrap();
        (&log).write_all(b"first\n").unwrap();
        log.state.lock().unwrap().len = MAX_BYTES + 1;
        (&log).write_all(b"second\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\n");
        assert_eq!(
            std::fs::read_to_string(rotated(&path, 1)).unwrap(),
            "first\n"
        );
        for _ in 0..KEEP + 1 {
            log.state.lock().unwrap().len = MAX_BYTES + 1;
            (&log).write_all(b"more\n").unwrap();
        }
        assert!(rotated(&path, KEEP).exists());
        assert!(!rotated(&path, KEEP + 1).exists());
    }

    #[test]
    fn starts_again_when_the_log_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("girard.log");
        let log = LogFile::open(&path).unwrap();
        (&log).write_all(b"first\n").unwrap();
        std::fs::remove_dir_all(dir.path().join("logs")).unwrap();
        // Found missing at the next check.
        log.state.lock().unwrap().unchecked = CHECK_EVERY;
        (&log).write_all(b"second\n").unwrap();
        (&log).write_all(b"third\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\nthird\n");
        // And when rotating.
        std::fs::remove_file(&path).unwrap();
        log.state.lock().unwrap().len = MAX_BYTES + 1;
        (&log).write_all(b"fourth\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "fourth\n");
    }
}
