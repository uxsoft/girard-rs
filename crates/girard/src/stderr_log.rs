//! Copies the process's stderr to `logs/stderr.log`. Native libraries and
//! Chromium report there, outside the tracing log: a display connection
//! that broke, say, just before the window vanished. The terminal still sees
//! everything.

use std::path::{Path, PathBuf};

/// The copy stops growing past this; the next run starts a fresh one.
#[cfg(unix)]
const MAX_BYTES: u64 = 5 * 1024 * 1024;

pub fn path() -> PathBuf {
    crate::log_file::path().with_file_name("stderr.log")
}

/// Routes fd 2 through a pipe copied to the terminal and to [`path`],
/// keeping the previous run's copy as `stderr.log.1`. Returns the original
/// stderr, for writers that shouldn't be copied (the tracing log already is
/// one). Call before other threads start writing to stderr.
pub fn capture() -> Option<std::fs::File> {
    #[cfg(unix)]
    {
        match unix::capture(&path()) {
            Ok(original) => Some(original),
            Err(err) => {
                eprintln!("could not copy stderr to {}: {err}", path().display());
                None
            }
        }
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Moves `path` to `<path>.1`, replacing an older copy.
fn rotate(path: &Path) {
    if path.exists() {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        let _ = std::fs::rename(path, old);
    }
}

#[cfg(unix)]
mod unix {
    use std::{
        fs::File,
        io::{self, Read as _, Write as _},
        os::fd::{FromRawFd as _, OwnedFd},
        path::Path,
    };

    pub fn capture(path: &Path) -> io::Result<File> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        super::rotate(path);
        let file = File::create(path)?;
        // SAFETY: plain fd calls; each fd returned is owned exactly once.
        let (original, reader) = unsafe {
            let original = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 0);
            if original < 0 {
                return Err(io::Error::last_os_error());
            }
            let original = OwnedFd::from_raw_fd(original);
            let mut fds = [0; 2];
            if libc::pipe(fds.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let (reader, writer) = (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]));
            // Children (Chromium's helpers, agents) don't keep the reader.
            libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
            if libc::dup2(fds[1], 2) < 0 {
                return Err(io::Error::last_os_error());
            }
            drop(writer);
            (original, reader)
        };
        let terminal = File::from(original.try_clone()?);
        std::thread::Builder::new()
            .name("stderr-log".into())
            .spawn(move || copy(File::from(reader), terminal, file))?;
        Ok(File::from(original))
    }

    fn copy(mut reader: File, mut terminal: File, mut file: File) {
        let mut buf = [0u8; 8192];
        let mut written = 0u64;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let _ = terminal.write_all(&buf[..n]);
            if written < super::MAX_BYTES && file.write_all(&buf[..n]).is_ok() {
                written += n as u64;
            }
        }
        // Writers to fd 2 mustn't block on a pipe nobody reads.
        // SAFETY: points fd 2 back at the original stderr.
        unsafe {
            use std::os::fd::AsRawFd as _;
            libc::dup2(terminal.as_raw_fd(), 2);
        }
    }

    #[cfg(test)]
    mod tests {
        /// Run by [`writes_reach_the_file_and_the_terminal`] in a process of
        /// its own, since it takes over fd 2.
        #[test]
        #[ignore = "run by writes_reach_the_file_and_the_terminal"]
        fn capturing_child() {
            let Some(path) = std::env::var_os("GIRARD_TEST_STDERR") else {
                return;
            };
            super::capture(std::path::Path::new(&path)).unwrap();
            eprintln!("hello from stderr");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }

        #[test]
        fn writes_reach_the_file_and_the_terminal() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("logs").join("stderr.log");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "previous run").unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "stderr_log::unix::tests::capturing_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("GIRARD_TEST_STDERR", &path)
                .output()
                .unwrap();
            assert!(output.status.success());
            let copy = std::fs::read_to_string(&path).unwrap();
            assert!(copy.contains("hello from stderr"), "{copy}");
            let terminal = String::from_utf8_lossy(&output.stderr);
            assert!(terminal.contains("hello from stderr"), "{terminal}");
            let old = std::fs::read_to_string(dir.path().join("logs").join("stderr.log.1"));
            assert_eq!(old.unwrap(), "previous run");
        }
    }
}
