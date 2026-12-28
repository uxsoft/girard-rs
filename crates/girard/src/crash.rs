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

/// How long a panic on the app's thread waits for the session saves queued.
const SAVE_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The thread [`install`] ran on: the app's, whose panics most often end it.
static APP_THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();

std::thread_local! {
    /// Whether a [`catch_panic`] on this thread recovers from a panic.
    static RECOVERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f`, `None` when it panics. The panic is logged, but isn't a crash:
/// for code that may fail on what it is given, such as a file's parser.
pub fn catch_panic<R>(f: impl FnOnce() -> R + std::panic::UnwindSafe) -> Option<R> {
    let before = RECOVERS.replace(true);
    let result = std::panic::catch_unwind(f);
    RECOVERS.set(before);
    result.ok()
}

/// Installs the panic hook; call before anything else can panic, on the
/// app's main thread.
pub fn install() {
    APP_THREAD.get_or_init(|| std::thread::current().id());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::log_repeat::flush_all();
        let report = format_report(info, &Backtrace::force_capture());
        tracing::error!("{report}");
        // Tokio catches panics on its threads, and `catch_panic` its own;
        // the app keeps running.
        let fatal = std::thread::current().name() != Some(crate::runtime::THREAD_NAME)
            && !RECOVERS.try_with(std::cell::Cell::get).unwrap_or(false);
        if let Err(err) = record(&store::data_dir(), &report, fatal) {
            eprintln!("could not write crash log: {err}");
        }
        // The panic has its report; the exit unwinding out of main brings
        // needs none.
        #[cfg(unix)]
        if fatal {
            native::CRASHING.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        previous(info);
        if APP_THREAD.get() == Some(&std::thread::current().id()) {
            // A panic on the main thread most often ends the app, and then
            // the saves queued would be lost. It goes on unwinding after, so
            // a `catch_unwind` on the way still recovers from it.
            store::flush_session_saves_within(SAVE_GRACE);
        }
    }));
}

/// Notes that the app is quitting, so exiting from here on is expected.
pub fn mark_quitting() {
    crate::log_repeat::flush_all();
    #[cfg(unix)]
    native::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Set once the lost display is in `crash.log`.
static DISPLAY_RECORDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records, as a crash, a quit that a lost Wayland connection brought
/// about: `error` is why GPUI's connection is lost, if it is (from
/// `gpui_web::stop_reading_display`). A lost connection ends GPUI's run,
/// so the app shuts down as though asked to quit; this tells that apart.
/// Call when the app quits. Only the first call records it.
pub fn record_lost_display(error: Option<String>) {
    if let Some(error) = error
        && !DISPLAY_RECORDED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        let report = lost_display_report(&error);
        tracing::error!("{report}");
        if let Err(err) = record(&store::data_dir(), &report, true) {
            eprintln!("could not write crash log: {err}");
        }
    }
}

fn lost_display_report(error: &str) -> String {
    // A backtrace would show only the quit, and take long to resolve
    // while the session saves wait.
    let hint = if error.starts_with("Io error") {
        "The compositor closed the connection without saying why: it may have restarted or crashed (its own log, `journalctl --user`), or dropped Girard for events left unread (girard.log's \"main thread blocked\" warnings, although Girard reads its events on a thread of its own)."
    } else {
        "GPUI shut down once the compositor closed its connection; girard.log has what led up to it."
    };
    native_report(&format!("lost the Wayland connection ({error})"), hint)
}

/// Records native crashes and exits that skipped quitting; call once at
/// startup, after [`install`].
pub fn install_native() {
    #[cfg(unix)]
    native::install(&store::data_dir());
}

/// Puts the crash signal handlers back if something (the browser engine
/// starting, say) replaced them.
pub fn reinstall_native() {
    #[cfg(unix)]
    if native::reinstall() {
        tracing::warn!("crash signal handlers were replaced; installed them again");
    }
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
/// Called while the process exits, so it uses no thread-locals, which panic
/// once the thread's are gone: not `std::thread::current`, nor local time.
fn native_report(what: &str, backtrace: &str) -> String {
    #[cfg(unix)]
    let name = {
        let (name, len) = native::thread_name();
        String::from_utf8_lossy(&name[..len]).into_owned()
    };
    #[cfg(not(unix))]
    let name = std::thread::current()
        .name()
        .unwrap_or_default()
        .to_string();
    format!(
        "=== {} {what} in thread '{}' (girard {})\n\n{backtrace}\n",
        chrono::Utc::now().to_rfc3339(),
        if name.is_empty() { "<unnamed>" } else { &name },
        env!("CARGO_PKG_VERSION"),
    )
}

#[cfg(unix)]
mod native {
    //! A crash signal's handler may only make async-signal-safe calls: on a
    //! small alternate stack, with the heap perhaps corrupt, it writes one
    //! line and the marker with plain system calls, then lets the signal end
    //! the process as before. The kernel log keeps where it happened, and a
    //! core dump, if the system keeps one, the backtrace.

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
    /// Set by the first crash signal or fatal panic: it has its report, and
    /// the exit that follows needs none.
    pub static CRASHING: AtomicBool = AtomicBool::new(false);

    const SIGNALS: [libc::c_int; 6] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
        // A trap instruction: failed assertions in libdispatch and
        // Chromium, and Rust's own on arm64.
        libc::SIGTRAP,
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
        PREVIOUS.get_or_init(|| Previous(SIGNALS.map(current)));
        for signal in SIGNALS {
            set_handler(signal);
        }
        // SAFETY: registers a plain function to run at exit.
        unsafe {
            libc::atexit(at_exit);
        }
    }

    /// Puts the handlers back where something replaced them since
    /// [`install`]; whether any had been.
    pub fn reinstall() -> bool {
        if PATHS.get().is_none() {
            return false;
        }
        let mut replaced = false;
        for signal in SIGNALS {
            if current(signal).sa_sigaction != handler() {
                set_handler(signal);
                replaced = true;
            }
        }
        replaced
    }

    fn current(signal: libc::c_int) -> libc::sigaction {
        // SAFETY: sigaction with a null action only reads the handler.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut old);
            old
        }
    }

    fn handler() -> libc::sighandler_t {
        handle as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) as usize
    }

    fn set_handler(signal: libc::c_int) {
        // SAFETY: `handle` only makes async-signal-safe calls.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handler();
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }

    pub fn signal_name(signal: libc::c_int) -> &'static str {
        match signal {
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGBUS => "SIGBUS",
            libc::SIGILL => "SIGILL",
            libc::SIGFPE => "SIGFPE",
            libc::SIGABRT => "SIGABRT",
            libc::SIGTRAP => "SIGTRAP",
            _ => "signal",
        }
    }

    /// Appends `bytes` to the file at `path` with system calls only,
    /// starting it over past [`super::MAX_LOG_BYTES`] as `record` does.
    fn append_raw(path: &CString, bytes: &[u8]) {
        // SAFETY: stat, open, write and close are async-signal-safe.
        unsafe {
            let mut stat: libc::stat = std::mem::zeroed();
            let too_big = libc::stat(path.as_ptr(), &mut stat) == 0
                && stat.st_size as u64 > super::MAX_LOG_BYTES;
            let mode = if too_big {
                libc::O_TRUNC
            } else {
                libc::O_APPEND
            };
            let fd = libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_CLOEXEC | mode,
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
            let mut line = Line::default();
            crash_line(&mut line, signal);
            append_raw(&paths.log, line.bytes());
            append_raw(&paths.marker, b"");
        }
        // SAFETY: a fault comes back when the instruction runs again, to the
        // handler saved before (Rust's stack overflow check). A sent signal
        // (`abort`, `kill`) doesn't, so it gets its default action: the
        // handler before might just return, as Rust's does.
        unsafe {
            // macOS can't tell a sent SIGSEGV from a fault (both code 2):
            // one sent goes to the handler before, which may just return,
            // as without this one.
            let sent = info.is_null() || (*info).si_code <= 0;
            if signal == libc::SIGTRAP {
                // Raised again for the handler before either way: on x86 a
                // trap comes after its instruction, which won't run again.
                if let Some(previous) = PREVIOUS.get() {
                    libc::sigaction(signal, &previous.0[ix], std::ptr::null_mut());
                }
                libc::raise(signal);
            } else if sent {
                libc::signal(signal, libc::SIG_DFL);
                libc::raise(signal);
            } else if let Some(previous) = PREVIOUS.get() {
                libc::sigaction(signal, &previous.0[ix], std::ptr::null_mut());
            }
        }
    }

    /// The calling thread's name and its length, with system calls only:
    /// safe in a signal handler and while the process exits. Linux keeps 15
    /// bytes of it, macOS 63.
    pub fn thread_name() -> ([u8; 64], usize) {
        let mut name = [0u8; 64];
        // SAFETY: plain system calls; PR_GET_NAME writes at most 16 bytes,
        // and the macOS/BSD call is told one byte less than the buffer so
        // the name stays NUL-terminated.
        unsafe {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr());
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            libc::pthread_getname_np(
                libc::pthread_self(),
                name.as_mut_ptr().cast(),
                name.len() - 1,
            );
        }
        let len = name.iter().position(|b| *b == 0).unwrap_or(name.len());
        (name, len)
    }

    /// Where the backtrace of a native crash is kept.
    #[cfg(target_vendor = "apple")]
    pub const BACKTRACE_HINT: &[u8] =
        b"macOS keeps the backtrace in ~/Library/Logs/DiagnosticReports";
    #[cfg(not(target_vendor = "apple"))]
    // Not every system keeps core dumps (apport drops those of unpackaged
    // apps), but the kernel logs a fault's library and offset: `segfault
    // at` for page faults, `traps:` for invalid opcodes and breakpoints,
    // `potentially unexpected fatal signal` on arm64. `dmesg_restrict`
    // may keep it from users without sudo.
    pub const BACKTRACE_HINT: &[u8] = b"journalctl -k | grep -E 'segfault|traps|fatal signal' (may need sudo) names the faulting library and offset; a core dump, if kept, has the backtrace";

    /// A line built on the stack, cut short rather than allocating.
    struct Line {
        buf: [u8; 256],
        len: usize,
    }

    impl Default for Line {
        fn default() -> Self {
            Self {
                buf: [0; 256],
                len: 0,
            }
        }
    }

    impl Line {
        fn push(&mut self, bytes: &[u8]) {
            let n = bytes.len().min(self.buf.len() - self.len);
            self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
            self.len += n;
        }

        fn push_number(&mut self, mut n: u64) {
            let mut digits = [0u8; 20];
            let mut i = digits.len();
            loop {
                i -= 1;
                digits[i] = b'0' + (n % 10) as u8;
                n /= 10;
                if n == 0 {
                    break;
                }
            }
            self.push(&digits[i..]);
        }

        fn bytes(&self) -> &[u8] {
            &self.buf[..self.len]
        }
    }

    /// `=== <unix time> native crash: <signal> in thread '<name>' (girard
    /// <version>)`, with system calls only.
    fn crash_line(line: &mut Line, signal: libc::c_int) {
        // SAFETY: a plain system call.
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let (name, name_len) = thread_name();
        line.push(b"=== ");
        line.push_number(now.max(0) as u64);
        line.push(b" (unix time) native crash: ");
        line.push(signal_name(signal).as_bytes());
        line.push(b" in thread '");
        line.push(&name[..name_len]);
        line.push(b"' (girard ");
        line.push(env!("CARGO_PKG_VERSION").as_bytes());
        line.push(b"); ");
        line.push(BACKTRACE_HINT);
        line.push(b"\n\n");
    }

    /// Records an exit that skipped quitting. The exiting thread's locals
    /// may be gone, so nothing here logs (tracing formats in thread-local
    /// buffers) or prints: a panic here would abort the exit.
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
        super::record(&paths.dir, &report, true).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_a_lost_display() {
        let dir = tempfile::tempdir().unwrap();
        let report = lost_display_report("Protocol error 0 on object wp_viewport@120");
        record(dir.path(), &report, true).unwrap();
        let log = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
        assert!(
            log.contains(
                "lost the Wayland connection (Protocol error 0 on object wp_viewport@120)"
            ),
            "{log}"
        );
        assert!(dir.path().join("crash-pending").exists());
    }

    #[test]
    fn a_closed_connection_points_at_the_compositor_first() {
        let report = lost_display_report("Io error: Broken pipe (os error 32)");
        assert!(
            report.contains("lost the Wayland connection (Io error: Broken pipe (os error 32))"),
            "{report}"
        );
        assert!(report.contains("restarted or crashed"), "{report}");
    }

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
        if ["panic", "caught", "recovered", "recovered-exit"].contains(&how.as_str()) {
            // The panic hook records under the data folder: `dir` here.
            install();
        }
        native::install(Path::new(&dir));
        // SAFETY: ends this test process, as the test asks.
        unsafe {
            match how.as_str() {
                "segv" => libc::raise(libc::SIGSEGV),
                "fault" => {
                    // A real fault: a write to a page that allows none.
                    let page = libc::mmap(
                        std::ptr::null_mut(),
                        4096,
                        libc::PROT_NONE,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                        -1,
                        0,
                    );
                    std::ptr::write_volatile(page.cast::<u8>(), 1);
                    0
                }
                "reset" => {
                    // As a library resetting the handlers would.
                    libc::signal(libc::SIGSEGV, libc::SIG_DFL);
                    assert!(native::reinstall());
                    assert!(!native::reinstall());
                    libc::raise(libc::SIGSEGV)
                }
                "exit" => {
                    // As the app: the thread has its handle and local time.
                    let _ = (std::thread::current(), chrono::Local::now());
                    libc::exit(3)
                }
                "breakpoint" => {
                    // As a failed assertion in libdispatch or Chromium.
                    #[cfg(target_arch = "aarch64")]
                    std::arch::asm!("brk #0xf000");
                    #[cfg(target_arch = "x86_64")]
                    std::arch::asm!("int3");
                    libc::raise(libc::SIGTRAP)
                }
                "panic" => panic!("boom on purpose"),
                "caught" => {
                    // As Markdown that its parser can't take.
                    let caught = std::panic::catch_unwind(|| panic!("caught on purpose"));
                    assert!(caught.is_err());
                    mark_quitting();
                    libc::exit(0)
                }
                "recovered" | "recovered-exit" => {
                    // As a document that its parser can't take.
                    assert_eq!(catch_panic(|| 1), Some(1));
                    assert_eq!(catch_panic(|| panic!("recovered on purpose")), None::<()>);
                    if how == "recovered" {
                        mark_quitting();
                    }
                    libc::exit(0)
                }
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
        let run_with = |how: &str, previous: &[u8]| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("crash.log"), previous).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "crash::tests::crashing_child", "--ignored"])
                .env("GIRARD_TEST_CRASH_DIR", dir.path())
                .env(store::DATA_DIR_VAR, dir.path())
                .env("GIRARD_TEST_CRASH", how)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            let log = std::fs::read_to_string(dir.path().join("crash.log")).unwrap_or_default();
            let marked = dir.path().join("crash-pending").exists();
            (status, log, marked)
        };
        let run = |how: &str| run_with(how, b"");

        // macOS can't tell a sent SIGSEGV from a fault, and lets the
        // handler before (Rust's) have it, which returns.
        let sent_segv_ends = !cfg!(target_vendor = "apple");
        let (status, log, marked) = run("segv");
        // The signal still ends the process as before.
        if sent_segv_ends {
            assert_eq!(status.signal(), Some(libc::SIGSEGV));
        }
        assert!(log.contains("native crash: SIGSEGV in thread '"), "{log}");
        // The hint fits the line whole, past the longest thread name that
        // `native::thread_name` reads: Linux keeps 15 bytes, macOS 63.
        let hint = std::str::from_utf8(native::BACKTRACE_HINT).unwrap();
        assert!(log.contains(&format!("{hint}\n\n")), "{log}");
        let longest_thread_name = if cfg!(target_vendor = "apple") {
            63
        } else {
            15
        };
        assert!(
            "=== 9999999999 (unix time) native crash: SIGSEGV in thread '' (girard ); \n\n".len()
                + longest_thread_name
                + env!("CARGO_PKG_VERSION").len()
                + hint.len()
                <= 256
        );
        assert!(marked);

        // macOS calls a write to a page that allows none a bus error.
        let (status, log, marked) = run("fault");
        let fault = if cfg!(target_vendor = "apple") {
            libc::SIGBUS
        } else {
            libc::SIGSEGV
        };
        assert_eq!(status.signal(), Some(fault));
        assert!(
            log.contains(&format!("native crash: {}", native::signal_name(fault))),
            "{log}"
        );
        assert!(marked);

        // Put back after something replaced them.
        let (status, log, marked) = run("reset");
        if sent_segv_ends {
            assert_eq!(status.signal(), Some(libc::SIGSEGV));
        }
        assert!(log.contains("native crash: SIGSEGV"), "{log}");
        assert!(marked);

        // An oversized log starts over, as for panics.
        let (_, log, _) = run_with("segv", &vec![b'x'; MAX_LOG_BYTES as usize + 1]);
        assert!(log.starts_with("=== "), "{}", &log[..log.len().min(80)]);

        // A panic's report is the only one: the exit after it isn't another.
        let (status, log, marked) = run("panic");
        assert!(!status.success());
        assert!(log.contains("boom on purpose"), "{log}");
        assert!(!log.contains("exit without quitting"), "{log}");
        assert!(marked);

        // One on the app's thread that is caught leaves the app running.
        let (status, log, _) = run("caught");
        assert_eq!(status.code(), Some(0), "{log}");
        assert!(log.contains("caught on purpose"), "{log}");

        // One expected is logged without counting as a crash, and a stray
        // exit after it is still recorded.
        let (status, log, marked) = run("recovered");
        assert_eq!(status.code(), Some(0), "{log}");
        assert!(log.contains("recovered on purpose"), "{log}");
        assert!(!marked);
        let (_, log, marked) = run("recovered-exit");
        assert!(log.contains("exit without quitting"), "{log}");
        assert!(marked);

        // Its report doesn't crash as the thread's locals go (on macOS).
        let (status, log, marked) = run("exit");
        assert_eq!(status.code(), Some(3), "{log}");
        assert!(log.contains("exit without quitting"), "{log}");
        assert!(marked);

        // Failed assertions in libdispatch and Chromium trap.
        let (status, log, marked) = run("breakpoint");
        assert_eq!(status.signal(), Some(libc::SIGTRAP));
        assert!(log.contains("native crash: SIGTRAP"), "{log}");
        assert!(marked);

        let (status, log, marked) = run("quit");
        assert_eq!(status.code(), Some(0));
        assert!(log.is_empty(), "{log}");
        assert!(!marked);
    }
}
