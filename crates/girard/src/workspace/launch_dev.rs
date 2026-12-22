//! The header's Launch button: runs `mise run dev` in a canvas terminal,
//! inside the session's sandbox when its agent has one, with a free `PORT`,
//! and opens `http://localhost:$PORT` in the canvas browser once something
//! listens there. It asks the session's agent to set the task up when there
//! is none. While the app runs, the button is its port, with a menu to open,
//! restart and stop it.

use crate::design::px;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gpui_kit::component::menu::PopupMenuItem;

use super::canvas_panel::session_canvas_scope;
use super::*;
use crate::canvas::CanvasTool;
use crate::canvas::terminal::InFront;

/// What the Launch button runs.
const DEV_COMMAND: &str = "mise run dev";

/// The most of mise's output the agent is shown.
const MAX_OUTPUT: usize = 2_000;

/// How often the launch's port is checked until the app is up, and for how
/// long: a first run may install the project's tools.
const LISTEN_POLL: Duration = Duration::from_millis(500);
/// And how often from then on.
const UP_POLL: Duration = Duration::from_secs(2);
/// How long a stopped app gets to leave its port before its processes are
/// ended.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long a shell gets back to its prompt after an interrupt, which
/// throws away what is typed meanwhile.
const PROMPT_AFTER: Duration = Duration::from_millis(300);
const LISTEN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);

/// Whether a launched app listens on its port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LaunchState {
    /// Not yet.
    Starting,
    Up,
    /// Not any more: it was stopped or it ended.
    Down,
}

impl LaunchState {
    /// What it is once the port was looked at: an app that lets go of its
    /// port for one look only restarts, as dev servers do. One that is gone
    /// stays so until it is launched again: whatever listens there by then
    /// is something else.
    fn after(self, listens: bool, missed: u32) -> Self {
        match (self, listens) {
            (Self::Down, _) => Self::Down,
            (_, true) => Self::Up,
            (Self::Up, false) if missed > 1 => Self::Down,
            (state, false) => state,
        }
    }
}

/// What a session's Launch button runs.
#[derive(Debug)]
pub(super) struct Launch {
    /// The terminal tab it runs in.
    pub tab: String,
    pub port: u16,
    pub state: LaunchState,
    /// When to say that nothing listened; none once said or up.
    deadline: Option<Instant>,
    /// Whether it is being stopped or restarted.
    ending: bool,
    /// Whether its page was opened in the browser.
    opened: bool,
    /// Looks at the port until the app is down.
    watch: Task<()>,
}

impl Launch {
    pub(super) fn new(tab: String, port: u16) -> Self {
        Self {
            tab,
            port,
            state: LaunchState::Starting,
            deadline: Some(Instant::now() + LISTEN_TIMEOUT),
            ending: false,
            opened: false,
            watch: Task::ready(()),
        }
    }
}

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
            DevTask::Unavailable(crate::text::truncate_bytes(&text, MAX_OUTPUT))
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
    /// The toolbar button that launches `session`'s dev server; while it
    /// runs, its port with a menu.
    pub(super) fn launch_button(
        &self,
        session: &Entity<Session>,
        labels: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = session.read(cx).id();
        if let Some(launch) = self.launches.get(id)
            && launch.state != LaunchState::Down
            && self.launch_running(id, &launch.tab)
        {
            return launch_menu(session, launch, cx);
        }
        let probing = self.launch_probes.contains(id);
        let tooltip: SharedString = if probing {
            "Starting…".into()
        } else {
            match launch_sandbox_name(session, cx) {
                Some(name) => format!("Run `{DEV_COMMAND}` in the “{name}” sandbox").into(),
                None => format!("Run `{DEV_COMMAND}`").into(),
            }
        };
        let session = session.clone();
        main_header::tool("launch-dev", Lucide::Play, "Run dev", labels)
            .disabled(probing)
            .tooltip(tooltip)
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.launch_dev(session.clone(), window, cx)
                }),
            )
            .into_any_element()
    }

    /// Runs the app again in the terminal an earlier launch opened, or in a
    /// new one.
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
            self.restart_launch(&id, window, cx);
            return;
        }
        self.launch_in_new_terminal(session, window, cx);
    }

    /// Checks for a `dev` task, in the session's sandbox when it has one, and
    /// runs it in a new terminal, or asks the agent for one.
    fn launch_in_new_terminal(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = session.read(cx).id().to_string();
        if !self.launch_probes.insert(id.clone()) {
            return;
        }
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
        let Some(tab) = self.launches.get(id).map(|l| l.tab.clone()) else {
            return false;
        };
        let Some(view) = self.canvas.terminals.get(&tab).map(|t| t.view.clone()) else {
            self.launches.remove(id);
            return false;
        };
        let Some(tabs) = self
            .settings
            .ui
            .canvas_tabs
            .values_mut()
            .find(|tabs| tabs.tabs.iter().any(|t| t.id == tab))
        else {
            self.launches.remove(id);
            return false;
        };
        tabs.select(&tab);
        self.settings.ui.canvas_open = true;
        self.save_settings();
        window.focus(&view.focus_handle(cx), cx);
        cx.notify();
        true
    }

    /// Whether `tab` is still session `id`'s open launch terminal.
    fn launch_running(&self, id: &str, tab: &str) -> bool {
        self.launches.get(id).is_some_and(|l| l.tab == tab)
            && self.canvas.terminals.contains_key(tab)
    }

    /// A free port that no open launch terminal uses.
    fn free_launch_port(&self) -> Option<u16> {
        let taken = self
            .launches
            .values()
            .filter(|launch| self.canvas.terminals.contains_key(&launch.tab))
            .map(|launch| launch.port)
            .collect();
        free_port(&taken)
    }

    /// Opens a terminal in `session`'s folder, in its own canvas scope and
    /// in its container when `in_sandbox`, runs [`DEV_COMMAND`] there on a
    /// free port and watches for the app.
    pub(super) fn open_launch_terminal(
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
        let Some(port) = self.free_launch_port() else {
            window.push_notification("No free port to launch the app on.", cx);
            return;
        };
        let tabs = self.settings.ui.canvas_tabs.entry(scope).or_default();
        let tab = tabs.add_terminal(cwd.clone());
        if in_sandbox && let Some(t) = tabs.tabs.iter_mut().find(|t| t.id == tab) {
            t.owner = Some(id.clone());
        }
        self.settings.ui.canvas_open = true;
        self.save_settings();
        let mut env = if in_sandbox {
            sandbox_env(&cwd)
        } else {
            Vec::new()
        };
        // What the app starts is the session's: Processes groups it there.
        env.push((crate::processes::SESSION_VAR.to_string(), id.clone()));
        let view = self.terminal_view_with_env(&tab, Some(&cwd), env, cx);
        view.update(cx, |view, _| view.run_command(&launch_command(port)));
        self.launches.insert(id.clone(), Launch::new(tab, port));
        if self.active.as_ref() == Some(session) {
            window.focus(&view.focus_handle(cx), cx);
        }
        self.watch_launch(session.clone(), window, cx);
    }

    /// Keeps the state of what `session` launched until it is down or its
    /// terminal is closed, and opens the app in the browser once it listens
    /// for the first time. It replaces the launch's previous watch.
    fn watch_launch(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = session.read(cx).id().to_string();
        let Some(launch) = self.launches.get(&id) else {
            return;
        };
        let (tab, port) = (launch.tab.clone(), launch.port);
        let watched = id.clone();
        let watch = cx.spawn_in(window, async move |this, cx| {
            let (mut wait, mut missed) = (LISTEN_POLL, 0);
            loop {
                cx.background_executor().timer(wait).await;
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
                missed = if up { 0 } else { missed + 1 };
                let state = this
                    .update_in(cx, |this, window, cx| {
                        let launch = this.launches.get_mut(&id).filter(|l| l.tab == tab)?;
                        let state = launch.state.after(up, missed);
                        if launch.state != state {
                            launch.state = state;
                            cx.notify();
                        }
                        if state != LaunchState::Starting {
                            launch.deadline = None;
                        } else if launch.deadline.is_some_and(|d| Instant::now() >= d) {
                            launch.deadline = None;
                            window.push_notification(
                                format!(
                                    "Nothing listened on port {port}. Make the `dev` task start \
                                     the app on `$PORT`."
                                ),
                                cx,
                            );
                        }
                        if up && !std::mem::replace(&mut launch.opened, true) {
                            this.open_launch_browser(&session, port, cx);
                        }
                        Some(state)
                    })
                    .ok()
                    .flatten();
                wait = match state {
                    Some(LaunchState::Starting) => LISTEN_POLL,
                    Some(LaunchState::Up) => UP_POLL,
                    Some(LaunchState::Down) | None => return,
                };
            }
        });
        if let Some(launch) = self.launches.get_mut(&watched) {
            launch.watch = watch;
        }
    }

    /// Ends what session `id` launched, as Ctrl+C in its terminal does, or
    /// else its processes; true once its port is free. Anything else that
    /// runs in the terminal is left alone. None when it is being ended
    /// already.
    fn end_launch(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Task<bool>> {
        let launch = self.launches.get_mut(id).filter(|l| !l.ending)?;
        let view = self.canvas.terminals.get(&launch.tab)?.view.clone();
        launch.ending = true;
        let (port, down) = (launch.port, launch.state == LaunchState::Down);
        let in_container = view.read(cx).containerized();
        let id = id.to_string();
        Some(cx.spawn(async move |_, cx| {
            let launched = async |cx: &mut AsyncApp| {
                if in_container {
                    return Vec::new();
                }
                let id = id.clone();
                cx.background_executor()
                    .spawn(async move { crate::processes::launched(&id, port) })
                    .await
            };
            let found = launched(cx).await;
            let front = view.update(cx, |view, _| view.in_front());
            let (interrupt, waits) = match front {
                InFront::Program(group) => {
                    let ours = crate::processes::any_in_group(&found, group);
                    (ours, ours)
                }
                // At its prompt, Ctrl+C only clears what is typed there: a
                // launch that hasn't started yet, or half a command the next
                // one would be added to.
                InFront::Shell => (true, false),
                // An app known to be gone isn't what would get it.
                InFront::Unknown => (!down, !down),
            };
            if interrupt {
                view.update(cx, |view, _| view.interrupt(false));
            }
            // Until the port is free and the app has left the terminal.
            let ended = async |grace: Duration, cx: &mut AsyncApp| {
                let deadline = Instant::now() + grace;
                loop {
                    cx.background_executor().timer(PROMPT_AFTER).await;
                    let look = cx
                        .background_executor()
                        .spawn(async move { listening(port) });
                    let left = !waits
                        || front == InFront::Unknown
                        || view.update(cx, |view, _| view.in_front()) != front;
                    if !look.await && left {
                        return true;
                    }
                    if Instant::now() >= deadline {
                        return false;
                    }
                }
            };
            if waits && ended(STOP_GRACE, cx).await {
                return true;
            }
            if in_container {
                if !interrupt {
                    return ended(Duration::ZERO, cx).await;
                }
                view.update(cx, |view, _| view.interrupt(true));
            } else {
                // Looked for again: the app may have restarted itself.
                let left = launched(cx).await;
                if left.is_empty() {
                    return ended(Duration::ZERO, cx).await;
                }
                cx.background_executor()
                    .spawn(async move { crate::processes::kill(&left) })
                    .await;
            }
            ended(STOP_GRACE, cx).await
        }))
    }

    /// Stops the app session `id` launched; its terminal stays.
    pub(super) fn stop_launch(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ended) = self.end_launch(id, cx) else {
            return;
        };
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let freed = ended.await;
            this.update_in(cx, |this, window, cx| {
                let Some(launch) = this.launches.get_mut(&id) else {
                    return;
                };
                launch.ending = false;
                if freed {
                    launch.state = LaunchState::Down;
                    launch.watch = Task::ready(());
                } else {
                    let port = launch.port;
                    window.push_notification(
                        format!("Port {port} is still in use. Stop the app in its terminal."),
                        cx,
                    );
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Ends what is left of what session `id` launched and runs it again, in
    /// the same terminal and on the same port; in a new terminal when the
    /// user runs something else there by now.
    pub(super) fn restart_launch(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ended) = self.end_launch(id, cx) else {
            return;
        };
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let freed = ended.await;
            this.update_in(cx, |this, window, cx| {
                let Some(launch) = this.launches.get_mut(&id) else {
                    return;
                };
                launch.ending = false;
                let mut port = launch.port;
                let was_down = launch.state == LaunchState::Down;
                if !freed && !was_down {
                    window.push_notification(
                        format!("Port {port} is still in use. Stop the app in its terminal."),
                        cx,
                    );
                    return;
                }
                launch.state = LaunchState::Down;
                launch.watch = Task::ready(());
                cx.notify();
                let view = this
                    .canvas
                    .terminals
                    .get(&launch.tab)
                    .map(|t| t.view.clone());
                let Some(session) = this.session_by_id(&id, cx) else {
                    return;
                };
                let Some(view) = view.filter(|view| !view.read(cx).runs_program()) else {
                    this.launch_in_new_terminal(session, window, cx);
                    return;
                };
                if !freed {
                    // Something else took the port since the app ended.
                    let Some(free) = this.free_launch_port() else {
                        window.push_notification("No free port to launch the app on.", cx);
                        return;
                    };
                    port = free;
                }
                let Some(launch) = this.launches.get_mut(&id) else {
                    return;
                };
                let opened = launch.opened && launch.port == port;
                *launch = Launch {
                    opened,
                    ..Launch::new(launch.tab.clone(), port)
                };
                view.update(cx, |view, _| view.run_command(&launch_command(port)));
                this.watch_launch(session, window, cx);
            })
            .ok();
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
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default();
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
        if self.canvas_scope(cx) == scope {
            self.settings.ui.canvas_open = true;
        }
        self.save_settings();
        cx.notify();
    }
}

/// The running app's port, green once it listens there, with its menu.
fn launch_menu(session: &Entity<Session>, launch: &Launch, cx: &Context<Workspace>) -> AnyElement {
    let theme = cx.theme();
    let up = launch.state == LaunchState::Up;
    let port = launch.port;
    let (text, fill) = if up {
        (theme.success, theme.success.opacity(0.1))
    } else {
        (theme.muted_foreground, theme.secondary)
    };
    let mark = if up {
        div()
            .size(px(7.))
            .rounded_full()
            .bg(theme.success)
            .into_any_element()
    } else {
        Icon::new(Lucide::Loader)
            .xsmall()
            .text_color(text)
            .into_any_element()
    };
    let (workspace, session) = (cx.weak_entity(), session.clone());
    crate::design::segment_in("launch-menu", text, fill, true, cx)
        .h(px(crate::design::COMPACT_CONTROL))
        .child(
            h_flex()
                .gap_1p5()
                .child(mark)
                .child(format!(":{port}"))
                .child(Icon::new(Lucide::ChevronDown).xsmall()),
        )
        .accessibility_label(if up {
            format!("App running on port {port}")
        } else {
            format!("App starting on port {port}")
        })
        .tooltip(if up {
            format!("Running on localhost:{port}")
        } else {
            format!("Starting on localhost:{port}…")
        })
        .dropdown_menu(move |menu, _, _| {
            let item = |label: &'static str,
                        icon: Lucide,
                        run: fn(
                &mut Workspace,
                &Entity<Session>,
                u16,
                &mut Window,
                &mut Context<Workspace>,
            )| {
                let (workspace, session) = (workspace.clone(), session.clone());
                PopupMenuItem::new(label)
                    .icon(Icon::new(icon))
                    .on_click(move |_, window, cx| {
                        workspace
                            .update(cx, |w, cx| run(w, &session, port, window, cx))
                            .ok();
                    })
            };
            menu.item(
                item(
                    "Open in Browser tab",
                    Lucide::Globe,
                    |w, session, port, _, cx| w.open_launch_browser(session, port, cx),
                )
                .disabled(!up),
            )
            .item(item(
                "Show terminal",
                Lucide::SquareTerminal,
                |w, session, _, window, cx| {
                    let id = session.read(cx).id().to_string();
                    w.show_launch_terminal(&id, window, cx);
                },
            ))
            .item(item("Copy address", Lucide::Copy, |_, _, port, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(launch_url(port)))
            }))
            .separator()
            .item(item(
                "Restart",
                Lucide::RotateCcw,
                |w, session, _, window, cx| {
                    let id = session.read(cx).id().to_string();
                    w.restart_launch(&id, window, cx)
                },
            ))
            .item(item("Stop", Lucide::Square, |w, session, _, window, cx| {
                let id = session.read(cx).id().to_string();
                w.stop_launch(&id, window, cx)
            }))
        })
        .into_any_element()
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
    fn a_launch_is_up_while_its_port_answers() {
        use LaunchState::*;
        assert_eq!(Starting.after(false, 50), Starting);
        assert_eq!(Starting.after(true, 0), Up);
        assert_eq!(Up.after(false, 1), Up, "reloading");
        assert_eq!(Up.after(false, 2), Down);
        assert_eq!(Down.after(false, 9), Down);
        assert_eq!(Down.after(true, 0), Down, "another program's port");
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
}
