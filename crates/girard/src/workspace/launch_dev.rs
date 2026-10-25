//! The header's Launch button: runs `mise run dev` in a canvas terminal, or
//! asks the session's agent to set the task up when there is none.

use std::path::Path;
use std::process::{Command, Stdio};

use gpui_kit::component::button::Button;

use super::canvas_panel::session_canvas_scope;
use super::*;

/// What the Launch button runs.
const DEV_COMMAND: &str = "mise run dev";

/// The most of mise's output the agent is shown.
const MAX_OUTPUT: usize = 2_000;

/// Whether `mise run dev` can run in a folder.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DevTask {
    Configured,
    /// mise has no `dev` task there, or couldn't tell; what it said.
    Unavailable(String),
}

/// Asks mise whether `cwd` has a `dev` task. Blocks on the `mise` process.
pub(super) fn probe_dev_task(cwd: &Path) -> DevTask {
    probe_with(Command::new("mise"), cwd)
}

fn probe_with(mut command: Command, cwd: &Path) -> DevTask {
    let output = command
        .args(["tasks", "info", "dev", "--json"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => DevTask::Configured,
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

/// The message asking the agent to set up the `dev` task in `cwd`.
pub(super) fn configure_dev_message(cwd: &Path, output: &str) -> String {
    format!(
        "Girard's Launch button runs `{DEV_COMMAND}` in `{}`, but it failed:\n\n\
         ```\n{output}\n```\n\n\
         Please set up a `dev` task in this project's mise config (e.g. `[tasks.dev]` in \
         `mise.toml`) that starts the app for local development, so `{DEV_COMMAND}` works. \
         If mise itself is missing or the config isn't trusted, tell me what I need to do.",
        cwd.display()
    )
}

impl Workspace {
    /// The header button that launches `session`'s dev server.
    pub(super) fn launch_button(
        &self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Button {
        let probing = self.launch_probes.contains(session.read(cx).id());
        let session = session.clone();
        crate::design::button("launch-dev")
            .icon(Lucide::Play)
            .small()
            .ghost()
            .disabled(probing)
            .tooltip(if probing {
                "Starting…"
            } else {
                "Run `mise run dev`"
            })
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.launch_dev(session.clone(), window, cx)
                }),
            )
    }

    /// Shows the terminal an earlier launch opened; otherwise checks for a
    /// `dev` task and runs it in a new terminal, or asks the agent for one.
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
        let probe = cx.background_executor().spawn({
            let cwd = cwd.clone();
            async move { probe_dev_task(&cwd) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let task = probe.await;
            this.update_in(cx, |this, window, cx| {
                this.launch_probes.remove(&id);
                match task {
                    DevTask::Configured => this.open_launch_terminal(&session, window, cx),
                    DevTask::Unavailable(output) => {
                        let message = configure_dev_message(&cwd, &output);
                        if let Err(err) = this.send_on_behalf(message, &session, cx) {
                            window.push_notification(err, cx);
                        }
                    }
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
            self.launch_terminals.remove(id);
            return false;
        };
        let Some(tabs) = self
            .settings
            .canvas_tabs
            .values_mut()
            .find(|tabs| tabs.tabs.iter().any(|t| t.id == tab))
        else {
            self.launch_terminals.remove(id);
            return false;
        };
        tabs.select(&tab);
        self.settings.canvas_open = true;
        self.save_settings();
        window.focus(&view.focus_handle(cx), cx);
        cx.notify();
        true
    }

    /// Opens a terminal in `session`'s folder, in its own canvas scope, and
    /// runs [`DEV_COMMAND`] there.
    fn open_launch_terminal(
        &mut self,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = session.read(cx);
        let id = s.id().to_string();
        let cwd = s.record.cwd.clone();
        // The scope is the session's own: another one may be on screen by now.
        let scope = session_canvas_scope(&s.record);
        let tab = self
            .settings
            .canvas_tabs
            .entry(scope)
            .or_default()
            .add_terminal(cwd.clone());
        self.settings.canvas_open = true;
        self.save_settings();
        let view = self.terminal_view(&tab, Some(&cwd), cx);
        view.read(cx).run_command(DEV_COMMAND);
        self.launch_terminals.insert(id, tab);
        if self.active.as_ref() == Some(session) {
            window.focus(&view.focus_handle(cx), cx);
        }
    }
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
            DevTask::Configured => panic!("an empty folder has no dev task"),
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
            DevTask::Configured => panic!("a missing mise finds no task"),
        }
    }

    #[::core::prelude::v1::test]
    fn message_names_the_folder_and_the_error() {
        let message = configure_dev_message(Path::new("/tmp/project"), "Task not found: dev");
        assert!(message.contains("`/tmp/project`"), "{message}");
        assert!(message.contains("Task not found: dev"), "{message}");
        assert!(message.contains("mise run dev"), "{message}");
    }

    #[::core::prelude::v1::test]
    fn truncates_on_a_char_boundary() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("ééé", 3), "é…");
    }
}
