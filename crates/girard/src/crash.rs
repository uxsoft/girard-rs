//! Records panics to `crash.log` in the data directory, so a window that
//! vanishes leaves something to diagnose, and tells the user on next launch.
//! A `running` marker, cleared on a clean quit, also catches the runs that
//! ended without a panic: killed for using too much memory, say.

use std::{
    backtrace::Backtrace,
    io::Write as _,
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::store;

/// `crash.log` is truncated before appending once it grows past this.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

pub fn log_path() -> PathBuf {
    store::data_dir().join("crash.log")
}

fn marker_path() -> PathBuf {
    store::data_dir().join("crash-pending")
}

fn running_path() -> PathBuf {
    store::data_dir().join("running")
}

/// Whether the previous run ended without clearing its marker.
static UNCLEAN: AtomicBool = AtomicBool::new(false);

/// Marks this run as running, remembering whether the last one ended
/// without a clean quit; call once at startup.
pub fn mark_running() {
    let unclean = mark(&running_path(), std::process::id());
    UNCLEAN.store(unclean, Ordering::Relaxed);
    if unclean {
        tracing::warn!("the last run of Girard didn't quit cleanly");
    }
}

/// Clears the marker [`mark_running`] wrote; call as the app quits.
pub fn clear_running() {
    let marker = running_path();
    if marker.exists()
        && let Err(err) = std::fs::remove_file(&marker)
    {
        tracing::warn!("clear running marker: {err}");
    }
}

/// Whether the last run ended without a clean quit; clears the flag.
pub fn take_unclean() -> bool {
    UNCLEAN.swap(false, Ordering::Relaxed)
}

/// Writes `pid` to `marker`: whether a marker was there from a run that is
/// gone (one still running shares the data folder and isn't a crash).
fn mark(marker: &Path, pid: u32) -> bool {
    let previous = std::fs::read_to_string(marker)
        .ok()
        .map(|text| text.trim().parse::<u32>().ok());
    let unclean = match previous {
        None => false,
        Some(Some(other)) if other != pid => !alive(other),
        Some(_) => true,
    };
    if let Some(dir) = marker.parent()
        && let Err(err) =
            std::fs::create_dir_all(dir).and_then(|()| std::fs::write(marker, pid.to_string()))
    {
        tracing::warn!("write running marker: {err}");
    }
    unclean
}

fn alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // SAFETY: signal 0 only checks the pid.
        i32::try_from(pid).is_ok_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Installs the panic hook; call before anything else can panic.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = format_report(info, &Backtrace::force_capture());
        tracing::error!("{report}");
        // Tokio catches panics on its threads; the app keeps running.
        let fatal = std::thread::current().name() != Some(crate::runtime::THREAD_NAME);
        if let Err(err) = record(&store::data_dir(), &report, fatal) {
            eprintln!("could not write crash log: {err}");
        }
        previous(info);
    }));
}

/// Whether the last run crashed; clears the flag.
pub fn take_pending() -> bool {
    let marker = marker_path();
    let pending = marker.exists();
    if pending && let Err(err) = std::fs::remove_file(&marker) {
        tracing::warn!("clear crash marker: {err}");
    }
    pending
}

fn format_report(info: &PanicHookInfo<'_>, backtrace: &Backtrace) -> String {
    let message = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "<non-string panic payload>".into());
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<unknown>".into());
    report(&message, &location, &backtrace.to_string())
}

fn report(message: &str, location: &str, backtrace: &str) -> String {
    let thread = std::thread::current();
    format!(
        "=== {} panic in thread '{}' at {location} (girard {})\n{message}\n\n{backtrace}\n",
        chrono::Local::now().to_rfc3339(),
        thread.name().unwrap_or("<unnamed>"),
        env!("CARGO_PKG_VERSION"),
    )
}

/// Appends `report` to `dir/crash.log`; `fatal` sets the next-launch marker.
fn record(dir: &Path, report: &str, fatal: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let log = dir.join("crash.log");
    let too_big = std::fs::metadata(&log).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .open(&log)?;
    file.write_all(report.as_bytes())?;
    if fatal {
        std::fs::write(dir.join("crash-pending"), b"")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_report_and_marker() {
        let dir = tempfile::tempdir().unwrap();
        let text = report("boom", "src/x.rs:1:2", "frame 0");
        record(dir.path(), &text, false).unwrap();
        assert!(!dir.path().join("crash-pending").exists());
        record(dir.path(), &text, true).unwrap();
        let log = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
        assert_eq!(log.matches("boom").count(), 2);
        assert!(log.contains("src/x.rs:1:2"));
        assert!(log.contains("frame 0"));
        assert!(dir.path().join("crash-pending").exists());
    }

    #[test]
    fn running_marker_catches_runs_that_did_not_quit() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("running");
        assert!(!mark(&marker, 1234));
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1234");
        // Left behind by a run that is gone.
        std::fs::write(&marker, u32::MAX.to_string()).unwrap();
        assert!(mark(&marker, 1234));
        // Another Girard still running on the same data.
        std::fs::write(&marker, std::process::id().to_string()).unwrap();
        assert!(!mark(&marker, 1234));
        std::fs::write(&marker, "garbage").unwrap();
        assert!(mark(&marker, 1234));
    }

    #[test]
    fn truncates_oversized_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("crash.log");
        std::fs::write(&log, vec![b'x'; MAX_LOG_BYTES as usize + 1]).unwrap();
        record(dir.path(), "fresh", true).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "fresh");
    }
}
