//! Keeps the process's stderr in `logs/stderr.log` when no terminal shows
//! it (started from the desktop). Native libraries and Chromium report
//! there, outside the tracing log: a display connection that broke, say,
//! just before the window vanished.
//!
//! fd 2 becomes the file itself rather than a pipe copied elsewhere: writes
//! land before a crash can lose them, and the processes Girard starts
//! inherit a file they can keep writing to after Girard quits. Under a
//! terminal stderr stays as it is; the terminal already shows it.

use std::path::{Path, PathBuf};

pub fn path() -> PathBuf {
    crate::log_file::path().with_file_name("stderr.log")
}

/// Points stderr at [`path`] unless it's a terminal, keeping the previous
/// run's file as `stderr.log.1`. True when it did: stderr then reaches no
/// one but the file, which the tracing log shouldn't fill. Call before
/// other threads start.
pub fn capture() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: isatty only inspects the descriptor.
        if unsafe { libc::isatty(2) } == 1 {
            return false;
        }
        match unix::redirect(&path()) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("could not keep stderr in {}: {err}", path().display());
                false
            }
        }
    }
    #[cfg(not(unix))]
    {
        false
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
    use std::{io, os::fd::AsRawFd as _, path::Path};

    /// Makes fd 2 the file at `path`, started afresh.
    pub fn redirect(path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        super::rotate(path);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        // SAFETY: dup2 onto fd 2; `file` keeps its own descriptor and closes it.
        if unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        /// Run by [`writes_go_straight_to_the_file`] in a process of its
        /// own, since it takes over fd 2.
        #[test]
        #[ignore = "run by writes_go_straight_to_the_file"]
        fn redirected_child() {
            let Some(path) = std::env::var_os("GIRARD_TEST_STDERR") else {
                return;
            };
            super::redirect(std::path::Path::new(&path)).unwrap();
            eprintln!("last words");
            // Nothing in between to lose them.
            std::process::abort();
        }

        #[test]
        fn writes_go_straight_to_the_file() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("logs").join("stderr.log");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "previous run").unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "stderr_log::unix::tests::redirected_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("GIRARD_TEST_STDERR", &path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(!status.success());
            let kept = std::fs::read_to_string(&path).unwrap();
            assert!(kept.contains("last words"), "{kept}");
            let old = std::fs::read_to_string(dir.path().join("logs").join("stderr.log.1"));
            assert_eq!(old.unwrap(), "previous run");
        }
    }
}
