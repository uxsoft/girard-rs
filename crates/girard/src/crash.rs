//! Records panics to `crash.log` in the data directory, so a window that
//! vanishes leaves something to diagnose, and tells the user on next launch.
//! On unix it records native crashes (a signal such as SIGSEGV) and exits
//! that skipped quitting (a library calling `exit`) there too.

use std::{
    backtrace::Backtrace,
    io::Write as _,
    panic::PanicHookInfo,
    path::{Path, PathBuf},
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

/// Notes that the app is quitting, so exiting from here on is expected.
pub fn mark_quitting() {
    #[cfg(unix)]
    native::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Records native crashes and exits that skipped quitting; call once at
/// startup, after [`install`].
pub fn install_native() {
    #[cfg(unix)]
    native::install(&store::data_dir());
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

/// The report for a run ending without a panic: `what` happened to it.
fn native_report(what: &str, backtrace: &str) -> String {
    let thread = std::thread::current();
    format!(
        "=== {} {what} in thread '{}' (girard {})\n\n{backtrace}\n",
        chrono::Local::now().to_rfc3339(),
        thread.name().unwrap_or("<unnamed>"),
        env!("CARGO_PKG_VERSION"),
    )
}

#[cfg(unix)]
mod native {
    //! A crash signal's handler can't safely do much: it first writes a fixed
    //! line and the marker with plain system calls, and only then tries the
    //! full report, which allocates, under an alarm in case that deadlocks.

    use std::{
        ffi::CString,
        os::unix::ffi::OsStrExt as _,
        path::Path,
        sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
        },
    };

    /// Set once quitting starts: exiting from then on is expected.
    pub static QUITTING: AtomicBool = AtomicBool::new(false);
    /// Set by the first crash signal, so a crash while reporting one ends.
    static CRASHING: AtomicBool = AtomicBool::new(false);

    const SIGNALS: [libc::c_int; 5] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
    ];

    struct Paths {
        dir: std::path::PathBuf,
        log: CString,
        marker: CString,
    }

    static PATHS: OnceLock<Paths> = OnceLock::new();
    static PREVIOUS: OnceLock<Previous> = OnceLock::new();

    struct Previous([libc::sigaction; SIGNALS.len()]);
    // SAFETY: only read, from the handler, after being set once.
    unsafe impl Sync for Previous {}
    unsafe impl Send for Previous {}

    pub fn install(dir: &Path) {
        let (Ok(log), Ok(marker)) = (
            CString::new(dir.join("crash.log").as_os_str().as_bytes()),
            CString::new(dir.join("crash-pending").as_os_str().as_bytes()),
        ) else {
            return;
        };
        let paths = Paths {
            dir: dir.to_path_buf(),
            log,
            marker,
        };
        if PATHS.set(paths).is_err() {
            return;
        }
        // SAFETY: sigaction with a null action only reads the handlers.
        let previous = SIGNALS.map(|signal| unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut old);
            old
        });
        PREVIOUS.get_or_init(|| Previous(previous));
        for signal in SIGNALS {
            // SAFETY: `handle` writes with system calls first; see the module.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handle
                    as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void)
                    as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
        // SAFETY: registers a plain function to run at exit.
        unsafe {
            libc::atexit(at_exit);
        }
    }

    fn signal_name(signal: libc::c_int) -> &'static str {
        match signal {
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGBUS => "SIGBUS",
            libc::SIGILL => "SIGILL",
            libc::SIGFPE => "SIGFPE",
            libc::SIGABRT => "SIGABRT",
            _ => "signal",
        }
    }

    /// Appends `bytes` to the file at `path` with system calls only.
    fn append_raw(path: &CString, bytes: &[u8]) {
        // SAFETY: open, write and close are async-signal-safe.
        unsafe {
            let fd = libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND | libc::O_CLOEXEC,
                0o644,
            );
            if fd >= 0 {
                libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                libc::close(fd);
            }
        }
    }

    extern "C" fn handle(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
        let Some(ix) = SIGNALS.iter().position(|s| *s == signal) else {
            return;
        };
        if !CRASHING.swap(true, Ordering::SeqCst)
            && let Some(paths) = PATHS.get()
        {
            let line = crash_line(signal);
            append_raw(&paths.log, &line.0[..line.1]);
            append_raw(&paths.marker, b"");
            // SAFETY: a stuck report ends the process when the alarm fires.
            unsafe {
                libc::alarm(5);
            }
            let report = super::native_report(
                &format!("native crash: {}", signal_name(signal)),
                &std::backtrace::Backtrace::force_capture().to_string(),
            );
            append_raw(&paths.log, report.as_bytes());
            // SAFETY: cancels the alarm set above.
            unsafe {
                libc::alarm(0);
            }
        }
        // SAFETY: restores the handler saved before. A fault comes back when
        // the instruction runs again; a sent signal is sent again.
        unsafe {
            if let Some(previous) = PREVIOUS.get() {
                libc::sigaction(signal, &previous.0[ix], std::ptr::null_mut());
            }
            let sent = info.is_null() || (*info).si_code <= 0;
            if sent || signal == libc::SIGABRT {
                libc::raise(signal);
            }
        }
    }

    /// `"\n=== native crash: <signal>\n"` in a stack buffer.
    fn crash_line(signal: libc::c_int) -> ([u8; 64], usize) {
        let mut buf = [0u8; 64];
        let mut len = 0;
        for part in [
            b"\n=== native crash: ".as_slice(),
            signal_name(signal).as_bytes(),
            b"\n",
        ] {
            buf[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        (buf, len)
    }

    extern "C" fn at_exit() {
        if QUITTING.load(Ordering::Relaxed) || CRASHING.load(Ordering::Relaxed) {
            return;
        }
        let Some(paths) = PATHS.get() else {
            return;
        };
        let report = super::native_report(
            "exit without quitting",
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        tracing::error!("{report}");
        if let Err(err) = super::record(&paths.dir, &report, true) {
            eprintln!("could not write crash log: {err}");
        }
    }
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
    fn truncates_oversized_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("crash.log");
        std::fs::write(&log, vec![b'x'; MAX_LOG_BYTES as usize + 1]).unwrap();
        record(dir.path(), "fresh", true).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "fresh");
    }

    /// Run by the tests below in a process of their own: crashes or exits
    /// as `GIRARD_TEST_CRASH` says, with the handlers installed.
    #[cfg(unix)]
    #[test]
    #[ignore = "run by native_crashes_and_stray_exits_are_recorded"]
    fn crashing_child() {
        let (Some(dir), Some(how)) = (
            std::env::var_os("GIRARD_TEST_CRASH_DIR"),
            std::env::var("GIRARD_TEST_CRASH").ok(),
        ) else {
            return;
        };
        native::install(Path::new(&dir));
        // SAFETY: ends this test process, as the test asks.
        unsafe {
            match how.as_str() {
                "segv" => libc::raise(libc::SIGSEGV),
                "exit" => libc::exit(3),
                _ => {
                    mark_quitting();
                    libc::exit(0)
                }
            };
        }
    }

    #[cfg(unix)]
    #[test]
    fn native_crashes_and_stray_exits_are_recorded() {
        use std::os::unix::process::ExitStatusExt as _;
        let run = |how: &str| {
            let dir = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crash::tests::crashing_child", "--ignored"])
                .env("GIRARD_TEST_CRASH_DIR", dir.path())
                .env("GIRARD_TEST_CRASH", how)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            let log = std::fs::read_to_string(dir.path().join("crash.log")).unwrap_or_default();
            let marked = dir.path().join("crash-pending").exists();
            (status, log, marked)
        };

        let (status, log, marked) = run("segv");
        // The signal still ends the process as before.
        assert_eq!(status.signal(), Some(libc::SIGSEGV));
        assert!(log.contains("native crash: SIGSEGV"), "{log}");
        assert!(marked);

        let (status, log, marked) = run("exit");
        assert_eq!(status.code(), Some(3));
        assert!(log.contains("exit without quitting"), "{log}");
        assert!(marked);

        let (status, log, marked) = run("quit");
        assert_eq!(status.code(), Some(0));
        assert!(log.is_empty(), "{log}");
        assert!(!marked);
    }
}
