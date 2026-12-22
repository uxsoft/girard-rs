//! Notices runs that ended without quitting: killed for using too much
//! memory, say, which leaves no panic in `crash.log`. Each running Girard
//! keeps a marker in `running/<pid>` holding the boot and its own start
//! time; quitting, or a termination signal (logout, shutdown, `kill`),
//! removes it. A marker whose process is gone, from this boot, is a run
//! that didn't quit.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::store;

fn dir() -> PathBuf {
    store::data_dir().join("running")
}

/// Whether a previous run ended without quitting.
static UNCLEAN: AtomicBool = AtomicBool::new(false);
/// Whether another Girard was running when this one started.
static OTHERS: AtomicBool = AtomicBool::new(false);

/// Which process a marker stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Instance {
    pid: u32,
    /// When the computer started, in seconds since the epoch.
    boot: u64,
    /// When the process started, likewise; tells a reused pid apart.
    start: u64,
}

impl Instance {
    fn parse(name: &str, content: &str) -> Option<Self> {
        let mut fields = content.split_whitespace().map(str::parse::<u64>);
        Some(Self {
            pid: name.parse().ok()?,
            boot: fields.next()?.ok()?,
            start: fields.next()?.ok()?,
        })
    }

    fn content(&self) -> String {
        format!("{} {}", self.boot, self.start)
    }
}

/// Marks this run as running, noting whether one before it ended without
/// quitting; call once at startup.
pub fn mark_running() {
    let pid = std::process::id();
    let mut system = System::new().ok();
    let me = Instance {
        pid,
        boot: System::boot_time().unwrap_or(0),
        start: start_time(&mut system, pid).unwrap_or(0),
    };
    let unclean = sweep(&dir(), &me, |pid| start_time(&mut system, pid));
    UNCLEAN.store(unclean, Ordering::Relaxed);
    OTHERS.store(others_in(&dir(), pid), Ordering::Relaxed);
    if unclean {
        tracing::warn!("an earlier run of Girard didn't quit cleanly");
    }
    let marker = dir().join(pid.to_string());
    if let Err(err) = std::fs::write(&marker, me.content()) {
        tracing::warn!("write running marker: {err}");
        return;
    }
    #[cfg(unix)]
    signals::clear_on_termination(&marker);
}

/// Removes this run's marker; call as the app quits.
pub fn clear_running() {
    let marker = dir().join(std::process::id().to_string());
    if let Err(err) = std::fs::remove_file(&marker)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("clear running marker: {err}");
    }
}

/// Whether another Girard was running when this one started (they share
/// files such as Chromium's log). Set by [`mark_running`].
pub fn others_running() -> bool {
    OTHERS.load(Ordering::Relaxed)
}

/// Whether `dir`, once swept, holds a marker other than `pid`'s: the
/// sweep leaves only those of Girards still running.
fn others_in(dir: &Path, pid: u32) -> bool {
    let me = pid.to_string();
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy() != me)
    })
}

/// Whether a previous run ended without quitting; clears the flag.
pub fn take_unclean() -> bool {
    UNCLEAN.swap(false, Ordering::Relaxed)
}

fn start_time(system: &mut Option<System>, pid: u32) -> Option<u64> {
    let system = system.as_mut()?;
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(pid).map(|p| p.start_time())
}

/// Removes the markers in `dir` of runs that are over, keeping those of
/// Girards still running (`running` gives a pid's start time): whether one
/// of them ended this boot without quitting. Markers from before a restart
/// of the computer don't count: shutting down ends every app.
fn sweep(dir: &Path, me: &Instance, mut running: impl FnMut(u32) -> Option<u64>) -> bool {
    // A single marker file, from before there was one per run.
    if dir.is_file() {
        let _ = std::fs::remove_file(dir);
    }
    if let Err(err) = std::fs::create_dir_all(dir) {
        tracing::warn!("create {}: {err}", dir.display());
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut unclean = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let other = std::fs::read_to_string(&path)
            .ok()
            .and_then(|content| Instance::parse(&name, &content));
        let over = match other {
            None => true,
            Some(other) if other.pid == me.pid => true,
            Some(other) if other.boot != me.boot => true,
            Some(other) => {
                let gone = running(other.pid) != Some(other.start);
                unclean |= gone;
                gone
            }
        };
        if over {
            let _ = std::fs::remove_file(&path);
        }
    }
    unclean
}

/// Removes the marker when a termination signal ends the process, then
/// lets the signal do what it did before.
#[cfg(unix)]
mod signals {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _, path::Path, sync::OnceLock};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

    static MARKER: OnceLock<CString> = OnceLock::new();
    static PREVIOUS: OnceLock<Previous> = OnceLock::new();

    struct Previous([libc::sigaction; SIGNALS.len()]);
    // SAFETY: only read, from the handler, after being set once.
    unsafe impl Sync for Previous {}
    unsafe impl Send for Previous {}

    pub fn clear_on_termination(marker: &Path) {
        let Ok(path) = CString::new(marker.as_os_str().as_bytes()) else {
            return;
        };
        if MARKER.set(path).is_err() {
            return;
        }
        // SAFETY: sigaction with a zeroed struct only reads the handlers.
        let previous = SIGNALS.map(|signal| unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut old);
            old
        });
        let previous = PREVIOUS.get_or_init(|| Previous(previous));
        for (signal, old) in SIGNALS.iter().zip(&previous.0) {
            // Ignored (`nohup`): the process won't end, so the marker stays.
            if old.sa_sigaction == libc::SIG_IGN {
                continue;
            }
            // SAFETY: `handle` only makes async-signal-safe calls.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handle as extern "C" fn(libc::c_int) as usize;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(*signal, &action, std::ptr::null_mut());
            }
        }
    }

    extern "C" fn handle(signal: libc::c_int) {
        if let Some(path) = MARKER.get() {
            // SAFETY: unlink is async-signal-safe; the path lives forever.
            unsafe {
                libc::unlink(path.as_ptr());
            }
        }
        let Some(ix) = SIGNALS.iter().position(|s| *s == signal) else {
            return;
        };
        if let Some(previous) = PREVIOUS.get() {
            // SAFETY: restores the handler saved before, then re-sends the
            // signal so it takes its usual course.
            unsafe {
                libc::sigaction(signal, &previous.0[ix], std::ptr::null_mut());
                libc::raise(signal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, other: &Instance) {
        std::fs::write(dir.join(other.pid.to_string()), other.content()).unwrap();
    }

    #[test]
    fn markers_tell_runs_that_did_not_quit_from_live_and_rebooted_ones() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("running");
        let me = Instance {
            pid: 10,
            boot: 1000,
            start: 2000,
        };
        assert!(!sweep(&dir, &me, |_| None));

        let live = Instance {
            pid: 20,
            boot: 1000,
            start: 1500,
        };
        let rebooted = Instance {
            pid: 30,
            boot: 500,
            start: 600,
        };
        write(&dir, &live);
        write(&dir, &rebooted);
        std::fs::write(dir.join("garbage"), "x").unwrap();
        let running = |pid| (pid == 20).then_some(1500);
        // Another Girard on the same data keeps its marker; one from before
        // a restart of the computer isn't a crash.
        assert!(!sweep(&dir, &me, running));
        assert!(dir.join("20").exists());
        assert!(!dir.join("30").exists() && !dir.join("garbage").exists());
        // The live one is another Girard; this run's own marker isn't.
        assert!(others_in(&dir, me.pid));
        std::fs::write(dir.join("10"), me.content()).unwrap();
        std::fs::remove_file(dir.join("20")).unwrap();
        assert!(!others_in(&dir, me.pid));
        std::fs::remove_file(dir.join("10")).unwrap();
        write(&dir, &live);

        // Gone this boot, or its pid now someone else's: didn't quit.
        assert!(sweep(&dir, &me, |pid| (pid == 20).then_some(1777)));
        assert!(!dir.join("20").exists());
        write(&dir, &live);
        assert!(sweep(&dir, &me, |_| None));
    }

    #[test]
    fn an_old_single_marker_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("running");
        std::fs::write(&dir, "1234").unwrap();
        let me = Instance {
            pid: 1,
            boot: 1,
            start: 1,
        };
        assert!(!sweep(&dir, &me, |_| None));
        assert!(dir.is_dir());
    }

    /// Run by [`termination_removes_the_marker`] in a process of its own.
    #[cfg(unix)]
    #[test]
    #[ignore = "run by termination_removes_the_marker"]
    fn terminated_child() {
        let Some(marker) = std::env::var_os("GIRARD_TEST_MARKER") else {
            return;
        };
        signals::clear_on_termination(Path::new(&marker));
        // SAFETY: raise only sends a signal to this process.
        unsafe {
            libc::raise(libc::SIGTERM);
        }
        unreachable!("SIGTERM should have ended the process");
    }

    #[cfg(unix)]
    #[test]
    fn termination_removes_the_marker() {
        use std::os::unix::process::ExitStatusExt as _;
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("123");
        std::fs::write(&marker, "1 2").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "run_marker::tests::terminated_child",
                "--ignored",
                "--nocapture",
            ])
            .env("GIRARD_TEST_MARKER", &marker)
            .status()
            .unwrap();
        // The signal still ends the process as before.
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert!(!marker.exists());
    }

    #[test]
    fn parses_markers() {
        assert_eq!(
            Instance::parse("42", "100 200\n"),
            Some(Instance {
                pid: 42,
                boot: 100,
                start: 200
            })
        );
        assert_eq!(Instance::parse("x", "100 200"), None);
        assert_eq!(Instance::parse("42", "100"), None);
    }
}
