//! One headless browser: its process, its DevTools connection, and who owns
//! each of its pages.

use std::collections::VecDeque;
use std::io::BufRead as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use serde_json::{Value, json};

use super::cdp::Cdp;
use super::{Owner, Owners};

/// Lines of the browser's error output kept for error messages.
const STDERR_LINES: usize = 20;

pub struct BrowserHost {
    pub cdp: Cdp,
    /// Shared with the agents' proxy connections.
    pub owners: Arc<Mutex<Owners>>,
    child: Mutex<Option<Child>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    /// Agents connected through the proxy.
    clients: Arc<AtomicUsize>,
}

/// Counts a connected agent while it lives.
pub struct ClientGuard(Arc<AtomicUsize>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl BrowserHost {
    /// Starts `binary` headless with its profile in `profile`, at display
    /// scale `scale`.
    pub fn launch(binary: &Path, profile: &Path, scale: f32) -> Result<Self> {
        std::fs::create_dir_all(profile)
            .with_context(|| format!("creating {}", profile.display()))?;
        let mut command = Command::new(binary);
        command
            .args(args(profile, scale))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let (cdp, child) =
            spawn(command, profile).with_context(|| format!("starting {}", binary.display()))?;
        let mut child = child;
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(pipe) = child.stderr.take() {
            let lines = stderr.clone();
            std::thread::Builder::new()
                .name("browser-stderr".into())
                .spawn(move || {
                    for line in std::io::BufReader::new(pipe).lines() {
                        let Ok(line) = line else { break };
                        let mut lines = lines.lock().unwrap_or_else(|e| e.into_inner());
                        if lines.len() == STDERR_LINES {
                            lines.pop_front();
                        }
                        lines.push_back(line);
                    }
                })
                .ok();
        }
        Ok(Self {
            cdp,
            owners: Arc::default(),
            child: Mutex::new(Some(child)),
            stderr,
            clients: Arc::default(),
        })
    }

    /// Waits for the browser to answer, watches its targets and downloads,
    /// and closes the page it starts with.
    pub async fn init(&self) -> Result<()> {
        let version = self
            .cdp
            .call("Browser.getVersion", json!({}), None)
            .await
            .map_err(|err| anyhow!("{err}{}", self.stderr_tail()))?;
        let product = version
            .get("product")
            .and_then(Value::as_str)
            .unwrap_or("?");
        tracing::info!("canvas browser started: {product}");
        let targets = self.cdp.call("Target.getTargets", json!({}), None).await?;
        self.cdp
            .call(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                None,
            )
            .await?;
        if let Some(downloads) = dirs::download_dir() {
            self.cdp
                .call(
                    "Browser.setDownloadBehavior",
                    json!({
                        "behavior": "allow",
                        "downloadPath": downloads,
                        "eventsEnabled": true,
                    }),
                    None,
                )
                .await
                .ok();
        }
        for info in targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if info.get("type").and_then(Value::as_str) == Some("page")
                && let Some(id) = info.get("targetId").and_then(Value::as_str)
            {
                self.cdp
                    .send("Target.closeTarget", json!({ "targetId": id }), None);
            }
        }
        Ok(())
    }

    /// Opens a page at `url` for `owner`, for a canvas tab that will show it.
    pub fn create_target(
        &self,
        url: &str,
        owner: Owner,
    ) -> impl Future<Output = Result<String>> + Send + 'static {
        let call = self
            .cdp
            .call("Target.createTarget", json!({ "url": url }), None);
        let owners = self.owners.clone();
        async move {
            let result = call.await?;
            let id = result
                .get("targetId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("the browser didn't open a page"))?
                .to_string();
            let mut owners = owners.lock().unwrap_or_else(|e| e.into_inner());
            owners.set(id.clone(), owner);
            owners.claim(id.clone());
            Ok(id)
        }
    }

    pub fn close_target(&self, id: &str) {
        self.cdp
            .send("Target.closeTarget", json!({ "targetId": id }), None);
    }

    pub fn owners(&self) -> std::sync::MutexGuard<'_, Owners> {
        self.owners.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn client(&self) -> ClientGuard {
        self.clients.fetch_add(1, Ordering::Relaxed);
        ClientGuard(self.clients.clone())
    }

    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::Relaxed)
    }

    /// Whether the browser process is gone.
    pub fn exited(&self) -> bool {
        self.cdp.is_closed()
    }

    /// The end of the browser's error output, for error messages.
    fn stderr_tail(&self) -> String {
        let lines = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let tail: Vec<&str> = lines
            .iter()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .take(5)
            .map(String::as_str)
            .collect();
        if tail.is_empty() {
            String::new()
        } else {
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            format!(": {}", tail.join(" "))
        }
    }

    /// Asks the browser to quit, so it saves its cookies, then kills it if it
    /// hasn't within `timeout`. Blocks until it is gone.
    pub fn shutdown(&self, timeout: Duration) {
        if let Some(child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            stop(&self.cdp, child, timeout);
        }
    }
}

impl Drop for BrowserHost {
    /// Stops the browser without blocking the caller.
    fn drop(&mut self) {
        let child = self
            .child
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(child) = child {
            let cdp = self.cdp.clone();
            std::thread::spawn(move || stop(&cdp, child, Duration::from_secs(5)));
        }
    }
}

fn stop(cdp: &Cdp, mut child: Child, timeout: Duration) {
    cdp.send("Browser.close", json!({}), None);
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    child.kill().ok();
    child.wait().ok();
}

fn args(profile: &Path, scale: f32) -> Vec<String> {
    let mut args = vec![
        "--headless=new".to_string(),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        format!("--force-device-scale-factor={scale}"),
        "--window-size=1280,800".into(),
        "--disable-features=Translate,MediaRouter".into(),
    ];
    // Keychain prompts would appear for a browser the user can't see.
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".into());
    } else if cfg!(target_os = "linux") {
        args.push("--password-store=basic".into());
    }
    if cfg!(unix) {
        args.push("--remote-debugging-pipe".into());
    } else {
        args.push("--remote-debugging-port=0".into());
    }
    args
}

/// Starts the browser with DevTools on fds 3 (its input) and 4 (its output).
#[cfg(unix)]
fn spawn(mut command: Command, _profile: &Path) -> Result<(Cdp, Child)> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::process::CommandExt as _;

    fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors pipe() writes.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: pipe() just returned these descriptors, owned by no one else.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        for fd in [&read, &write] {
            // SAFETY: setting FD_CLOEXEC on a descriptor we own.
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        Ok((read, write))
    }

    let (browser_in, to_browser) = pipe()?;
    let (from_browser, browser_out) = pipe()?;
    let (child_in, child_out) = (browser_in.as_raw_fd(), browser_out.as_raw_fd());
    // SAFETY: only async-signal-safe calls (fcntl, dup2, prctl) run between
    // fork and exec.
    unsafe {
        command.pre_exec(move || {
            // Copied out of the way first, so neither lands on 3 or 4 early.
            let input = libc::fcntl(child_in, libc::F_DUPFD, 10);
            let output = libc::fcntl(child_out, libc::F_DUPFD, 10);
            if input < 0 || output < 0 || libc::dup2(input, 3) < 0 || libc::dup2(output, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(input);
            libc::close(output);
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let child = command.spawn()?;
    drop((browser_in, browser_out));
    let cdp = Cdp::from_pipes(
        std::fs::File::from(from_browser),
        std::fs::File::from(to_browser),
    );
    Ok((cdp, child))
}

/// Starts the browser on a random DevTools port and connects to it.
#[cfg(not(unix))]
fn spawn(mut command: Command, profile: &Path) -> Result<(Cdp, Child)> {
    let port_file = profile.join("DevToolsActivePort");
    std::fs::remove_file(&port_file).ok();
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let url = loop {
        if let Ok(text) = std::fs::read_to_string(&port_file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                break format!("ws://127.0.0.1:{}{}", port.trim(), path.trim());
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            anyhow::bail!("the browser exited ({status})");
        }
        if Instant::now() > deadline {
            child.kill().ok();
            anyhow::bail!("the browser didn't open its DevTools port");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let cdp = crate::runtime::rt().block_on(Cdp::connect_websocket(&url))?;
    Ok((cdp, child))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn runs_headless_with_its_profile_and_scale() {
        let args = args(Path::new("/p/project"), 2.);
        assert!(args.contains(&"--headless=new".to_string()));
        assert!(args.contains(&"--user-data-dir=/p/project".to_string()));
        assert!(args.contains(&"--force-device-scale-factor=2".to_string()));
        if cfg!(unix) {
            assert!(args.contains(&"--remote-debugging-pipe".to_string()));
        }
    }

    /// Starts the installed browser; skipped when there is none.
    #[::core::prelude::v1::test]
    #[ignore]
    fn starts_opens_and_closes_pages() {
        let Some(binary) = super::super::locate::find() else {
            eprintln!("no browser installed");
            return;
        };
        let profile = tempfile::tempdir().unwrap();
        let host = BrowserHost::launch(&binary, profile.path(), 1.).unwrap();
        futures::executor::block_on(host.init()).unwrap();
        let id =
            futures::executor::block_on(host.create_target("about:blank", Owner::User)).unwrap();
        assert_eq!(host.owners().get(&id), Some(&Owner::User));
        let targets =
            futures::executor::block_on(host.cdp.call("Target.getTargets", json!({}), None))
                .unwrap();
        let pages: Vec<&str> = targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| t["targetId"].as_str())
            .collect();
        assert_eq!(pages, [id.as_str()], "the starting page is closed");
        host.close_target(&id);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!host.exited(), "the browser outlives its last page");
        host.shutdown(Duration::from_secs(5));
    }
}
