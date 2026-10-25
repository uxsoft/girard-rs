//! The header's Launch button: runs `mise run dev` in a canvas terminal,
//! inside the session's sandbox when its agent has one, with a free `PORT`,
//! and opens `http://localhost:$PORT` in the canvas browser once something
//! listens there. It asks the session's agent to set the task up when there
//! is none.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gpui_kit::component::button::Button;

use super::canvas_panel::session_canvas_scope;
use super::*;
use crate::canvas::CanvasTool;

/// What the Launch button runs.
const DEV_COMMAND: &str = "mise run dev";

/// The most of mise's output the agent is shown.
const MAX_OUTPUT: usize = 2_000;

/// How often the launch's port is checked, and for how long: a first run
/// may install the project's tools.
const LISTEN_POLL: Duration = Duration::from_millis(500);
const LISTEN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);

/// Whether `mise run dev` can run in a folder.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DevTask {
    Configured,
    /// mise has no `dev` task there, or couldn't tell; what it said.
    Unavailable(String),
    /// There is no `mise` to run: the sandbox's image lacks it.
    NoMise,
}

/// Asks mise whether `cwd` has a `dev` task. Blocks on the `mise` process.
pub(super) fn probe_dev_task(cwd: &Path) -> DevTask {
    probe_with(Command::new("mise"), cwd)
}

/// Asks mise inside `exec`'s container whether `cwd` has a `dev` task.
/// Blocks on the `podman exec`.
fn probe_in_container(exec: &agent_core::container::ContainerExec, cwd: &Path) -> DevTask {
    let mut mise = tokio::process::Command::new("mise");
    mise.current_dir(cwd).envs(sandbox_env(cwd));
    let (wrapped, _guard) = exec.wrap(mise, false);
    probe_with(wrapped.into_std(), cwd)
}

fn probe_with(mut command: Command, cwd: &Path) -> DevTask {
    let output = command
        .args(["tasks", "info", "dev", "--json"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => DevTask::Configured,
        // What `sh` exits with when the program isn't found.
        Ok(output) if output.status.code() == Some(127) => DevTask::NoMise,
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let text = match stderr.trim() {
                "" => format!("mise exited with {}", output.status),
                text => text.to_string(),
            };
            DevTask::Unavailable(truncate(&text, MAX_OUTPUT))
        }
        Err(err) => DevTask::Unavailable(format!("mise could not be started: {err}")),
    }
}

/// What mise gets inside a sandbox: it trusts the session folder's config,
/// which it has never seen in the container's home volume, and installs the
/// tools it asks for without asking.
fn sandbox_env(cwd: &Path) -> Vec<(String, String)> {
    vec![
        (
            "MISE_TRUSTED_CONFIG_PATHS".into(),
            cwd.display().to_string(),
        ),
        ("MISE_YES".into(), "1".into()),
    ]
}

/// `text` cut to at most `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// The command the launch terminal runs.
fn launch_command(port: u16) -> String {
    format!("PORT={port} {DEV_COMMAND}")
}

/// The page a launch on `port` opens.
fn launch_url(port: u16) -> String {
    format!("http://localhost:{port}")
}

/// Whether `url` is a page of the app a launch on `port` serves.
fn serves_port(url: &str, port: u16) -> bool {
    ["localhost", "127.0.0.1"].iter().any(|host| {
        url.strip_prefix(&format!("http://{host}:{port}"))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
    })
}

/// A port nothing listens on and no other launch holds. Sandboxes share
/// this computer's network, so what is free here is free in them too.
fn free_port(taken: &HashSet<u16>) -> Option<u16> {
    (0..16).find_map(|_| {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .ok()?
            .local_addr()
            .ok()?
            .port();
        (!taken.contains(&port)).then_some(port)
    })
}

/// Whether something accepts connections on `port`, over IPv4 or IPv6.
fn listening(port: u16) -> bool {
    [
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .any(|addr| TcpStream::connect_timeout(addr, CONNECT_TIMEOUT).is_ok())
}

/// The message asking the agent to set up the `dev` task in `cwd`;
/// `sandbox` names the sandbox it runs in, if any.
pub(super) fn configure_dev_message(cwd: &Path, output: &str, sandbox: Option<&str>) -> String {
    let place = match sandbox {
        Some(name) => format!("in `{}`, inside the “{name}” sandbox", cwd.display()),
        None => format!("in `{}`", cwd.display()),
    };
    format!(
        "Girard's Launch button runs `{DEV_COMMAND}` {place}, but it failed:\n\n\
         ```\n{output}\n```\n\n\
         Please set up a `dev` task in this project's mise config (e.g. `[tasks.dev]` in \
         `mise.toml`) that starts the app for local development, so `{DEV_COMMAND}` works. \
         Launch sets `PORT` to a free port and opens `http://localhost:$PORT` in Girard's \
         browser, so the app should listen on `$PORT`. \
         If mise itself is missing or the config isn't trusted, tell me what I need to do.",
    )
}

/// What a Launch click found out.
enum Probe {
    Task(DevTask),
    /// The session's container didn't start.
    NoContainer(String),
}

impl Workspace {
    /// The header button that launches `session`'s dev server.
    pub(super) fn launch_button(
        &self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Button {
        let probing = self.launch_probes.contains(session.read(cx).id());
        let tooltip: SharedString = if probing {
            "Starting…".into()
        } else {
            match launch_sandbox_name(session, cx) {
                Some(name) => format!("Run `{DEV_COMMAND}` in the “{name}” sandbox").into(),
                None => format!("Run `{DEV_COMMAND}`").into(),
            }
        };
        let session = session.clone();
        crate::design::button("launch-dev")
            .icon(Lucide::Play)
            .small()
            .ghost()
            .disabled(probing)
            .tooltip(tooltip)
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.launch_dev(session.clone(), window, cx)
                }),
            )
    }

    /// Shows the terminal an earlier launch opened; otherwise checks for a
    /// `dev` task, in the session's sandbox when it has one, and runs it in
    /// a new terminal, or asks the agent for one.
    pub(super) fn launch_dev(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = session.read(cx).id().to_string();
        if self.launch_probes.contains(&id) {
            return;
        }
        if self.show_launch_terminal(&id, window, cx) {
            return;
        }
        self.launch_probes.insert(id.clone());
        cx.notify();
        let cwd = session.read(cx).record.cwd.clone();
        let spec = self.session_container(&session, cx);
        let sandbox = spec.as_ref().map(|s| s.sandbox_name.clone());
        let prepare = spec.map(|spec| crate::containers::sessions::prepare(spec, cx));
        cx.spawn_in(window, async move |this, cx| {
            let probe = {
                let cwd = cwd.clone();
                match prepare {
                    None => Probe::Task(
                        cx.background_executor()
                            .spawn(async move { probe_dev_task(&cwd) })
                            .await,
                    ),
                    Some(prepare) => match prepare.await {
                        Ok(exec) => Probe::Task(
                            cx.background_executor()
                                .spawn(async move { probe_in_container(&exec, &cwd) })
                                .await,
                        ),
                        Err(err) => Probe::NoContainer(err),
                    },
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.launch_probes.remove(&id);
                match probe {
                    Probe::Task(DevTask::Configured) => {
                        this.open_launch_terminal(&session, sandbox.is_some(), window, cx)
                    }
                    Probe::Task(DevTask::Unavailable(output)) => {
                        let message = configure_dev_message(&cwd, &output, sandbox.as_deref());
                        if let Err(err) = this.send_on_behalf(message, &session, cx) {
                            window.push_notification(err, cx);
                        }
                    }
                    Probe::Task(DevTask::NoMise) => {
                        let name = sandbox.as_deref().unwrap_or("session's");
                        window.push_notification(
                            format!(
                                "The “{name}” sandbox has no mise. Add it to its Dockerfile in \
                                 Settings → Sandboxes (Reset to template installs it)."
                            ),
                            cx,
                        );
                    }
                    Probe::NoContainer(err) => window.push_notification(err, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Selects and focuses the terminal session `id` launched, if it is still
    /// open; returns whether it was.
    fn show_launch_terminal(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.launch_terminals.get(id).cloned() else {
            return false;
        };
        let Some(view) = self.terminals.get(&tab).map(|t| t.view.clone()) else {
            self.forget_launch(id);
            return false;
        };
        let Some(tabs) = self
            .settings
            .canvas_tabs
            .values_mut()
            .find(|tabs| tabs.tabs.iter().any(|t| t.id == tab))
        else {
            self.forget_launch(id);
            return false;
        };
        tabs.select(&tab);
        self.settings.canvas_open = true;
        self.save_settings();
        window.focus(&view.focus_handle(cx), cx);
        cx.notify();
        true
    }

    /// Drops session `id`'s launch, whose terminal is gone, and its port.
    fn forget_launch(&mut self, id: &str) {
        self.launch_terminals.remove(id);
        self.launch_ports.remove(id);
    }

    /// Whether `tab` is still session `id`'s open launch terminal.
    fn launch_running(&self, id: &str, tab: &str) -> bool {
        self.launch_terminals.get(id).is_some_and(|t| t == tab) && self.terminals.contains_key(tab)
    }

    /// Opens a terminal in `session`'s folder, in its own canvas scope and
    /// in its container when `in_sandbox`, runs [`DEV_COMMAND`] there on a
    /// free port and watches for the app.
    fn open_launch_terminal(
        &mut self,
        session: &Entity<Session>,
        in_sandbox: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = session.read(cx);
        let id = s.id().to_string();
        let cwd = s.record.cwd.clone();
        // The scope is the session's own: another one may be on screen by now.
        let scope = session_canvas_scope(&s.record);
        let taken: HashSet<u16> = self
            .launch_ports
            .iter()
            .filter(|(session, _)| {
                self.launch_terminals
                    .get(*session)
                    .is_some_and(|tab| self.terminals.contains_key(tab))
            })
            .map(|(_, port)| *port)
            .collect();
        let Some(port) = free_port(&taken) else {
            window.push_notification("No free port to launch the app on.", cx);
            return;
        };
        let tabs = self.settings.canvas_tabs.entry(scope).or_default();
        let tab = tabs.add_terminal(cwd.clone());
        if in_sandbox && let Some(t) = tabs.tabs.iter_mut().find(|t| t.id == tab) {
            t.owner = Some(id.clone());
        }
        self.settings.canvas_open = true;
        self.save_settings();
        let env = if in_sandbox {
            sandbox_env(&cwd)
        } else {
            Vec::new()
        };
        let view = self.terminal_view_with_env(&tab, Some(&cwd), env, cx);
        view.update(cx, |view, _| view.run_command(&launch_command(port)));
        self.launch_terminals.insert(id.clone(), tab.clone());
        self.launch_ports.insert(id.clone(), port);
        if self.active.as_ref() == Some(session) {
            window.focus(&view.focus_handle(cx), cx);
        }
        self.watch_launch(session.clone(), tab, port, window, cx);
    }

    /// Opens the app in the browser once something listens on `port`,
    /// while `tab` is still the session's launch terminal.
    fn watch_launch(
        &mut self,
        session: Entity<Session>,
        tab: String,
        port: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = session.read(cx).id().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let deadline = Instant::now() + LISTEN_TIMEOUT;
            loop {
                cx.background_executor().timer(LISTEN_POLL).await;
                let running = this
                    .update(cx, |this, _| this.launch_running(&id, &tab))
                    .unwrap_or(false);
                if !running {
                    return;
                }
                let up = cx
                    .background_executor()
                    .spawn(async move { listening(port) })
                    .await;
                if up {
                    this.update(cx, |this, cx| this.open_launch_browser(&session, port, cx))
                        .ok();
                    return;
                }
                if Instant::now() >= deadline {
                    this.update_in(cx, |_, window, cx| {
                        window.push_notification(
                            format!(
                                "Nothing listened on port {port}. Make the `dev` task start \
                                 the app on `$PORT`."
                            ),
                            cx,
                        )
                    })
                    .ok();
                    return;
                }
            }
        })
        .detach();
    }

    /// Shows the app a launch serves on `port` in a browser tab of
    /// `session`'s scope, reusing one that shows it already.
    fn open_launch_browser(
        &mut self,
        session: &Entity<Session>,
        port: u16,
        cx: &mut Context<Self>,
    ) {
        let scope = session_canvas_scope(&session.read(cx).record);
        let tabs = self.settings.canvas_tabs.entry(scope.clone()).or_default();
        let shown = tabs
            .tabs
            .iter()
            .find(|t| {
                t.tool == CanvasTool::Browser
                    && t.url.as_deref().is_some_and(|url| serves_port(url, port))
            })
            .map(|t| t.id.clone());
        match shown {
            Some(tab) => tabs.select(&tab),
            None => {
                tabs.add_browser(launch_url(port), None, true);
            }
        }
        if self.canvas_scope(cx).as_deref() == Some(scope.as_str()) {
            self.settings.canvas_open = true;
        }
        self.save_settings();
        cx.notify();
    }
}

/// The name of the sandbox `session`'s agent runs in, if any.
fn launch_sandbox_name(session: &Entity<Session>, cx: &App) -> Option<String> {
    let agent = session.read(cx).record.setup.agent.as_deref()?;
    let agents = crate::agents::try_hub(cx)?;
    let sandbox = agents
        .read(cx)
        .get(agent)?
        .config
        .as_ref()
        .ok()?
        .sandbox
        .clone()?;
    let sandboxes = crate::sandboxes::try_hub(cx)?;
    sandboxes
        .read(cx)
        .sandboxes()
        .iter()
        .find(|s| s.id == sandbox)
        .map(|s| s.name().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mise() -> Option<Command> {
        Command::new("mise")
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|_| Command::new("mise"))
    }

    #[::core::prelude::v1::test]
    fn finds_a_configured_dev_task() {
        let Some(mut command) = mise() else {
            eprintln!("mise isn't installed; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("mise.toml"),
            "[tasks.dev]\nrun = \"true\"\n",
        )
        .unwrap();
        command.env("MISE_TRUSTED_CONFIG_PATHS", dir.path());
        assert_eq!(probe_with(command, dir.path()), DevTask::Configured);
    }

    #[::core::prelude::v1::test]
    fn reports_a_missing_dev_task() {
        let Some(command) = mise() else {
            eprintln!("mise isn't installed; skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        match probe_with(command, dir.path()) {
            DevTask::Unavailable(output) => assert!(output.contains("dev"), "{output}"),
            other => panic!("an empty folder has no dev task: {other:?}"),
        }
    }

    #[::core::prelude::v1::test]
    fn reports_mise_that_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let command = Command::new(dir.path().join("no-such-mise"));
        match probe_with(command, dir.path()) {
            DevTask::Unavailable(output) => {
                assert!(output.starts_with("mise could not be started"), "{output}")
            }
            other => panic!("a missing mise finds no task: {other:?}"),
        }
    }

    /// In a container, a missing mise is the exec shim's `sh` exiting 127.
    #[::core::prelude::v1::test]
    fn tells_a_sandbox_without_mise() {
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new("sh");
        command.args(["-c", r#"exec "$0" "$@""#, "no-such-mise"]);
        assert_eq!(probe_with(command, dir.path()), DevTask::NoMise);
    }

    #[::core::prelude::v1::test]
    fn message_names_the_folder_the_error_and_the_port() {
        let message = configure_dev_message(Path::new("/tmp/project"), "Task not found: dev", None);
        assert!(message.contains("in `/tmp/project`, but"), "{message}");
        assert!(message.contains("Task not found: dev"), "{message}");
        assert!(message.contains("mise run dev"), "{message}");
        assert!(message.contains("`$PORT`"), "{message}");
        let sandboxed = configure_dev_message(
            Path::new("/tmp/project"),
            "Task not found: dev",
            Some("Dev"),
        );
        assert!(
            sandboxed.contains("inside the “Dev” sandbox"),
            "{sandboxed}"
        );
    }

    #[::core::prelude::v1::test]
    fn runs_the_dev_task_on_its_port() {
        assert_eq!(launch_command(5123), "PORT=5123 mise run dev");
        assert_eq!(launch_url(5123), "http://localhost:5123");
    }

    #[::core::prelude::v1::test]
    fn knows_the_pages_of_a_port() {
        assert!(serves_port("http://localhost:5123", 5123));
        assert!(serves_port("http://localhost:5123/login?next=/", 5123));
        assert!(serves_port("http://127.0.0.1:5123#top", 5123));
        assert!(!serves_port("http://localhost:51234", 5123));
        assert!(!serves_port("https://localhost:5123", 5123));
        assert!(!serves_port("http://example.com:5123", 5123));
    }

    #[::core::prelude::v1::test]
    fn picks_a_free_port_no_launch_holds() {
        let port = free_port(&HashSet::new()).expect("a free port");
        assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
        let held = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        assert!(listening(held.local_addr().unwrap().port()));
        let taken = HashSet::from([port]);
        assert_ne!(free_port(&taken), Some(port));
    }

    #[::core::prelude::v1::test]
    fn truncates_on_a_char_boundary() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("ééé", 3), "é…");
    }
}
