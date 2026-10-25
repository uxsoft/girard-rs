//! The form for a project's worktree hooks: the ignored files new ticket
//! worktrees get from the main checkout, and the setup and teardown
//! scripts run in them.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    code_editor::{self, CodeEditor, CodeEditorEvent},
    kanban::hooks::{self, Hook},
    movable_dialog::MovableDialogExt as _,
    store::WorktreeConfig,
};

/// The form was submitted; the opener stores it and closes the dialog.
pub struct Saved(pub WorktreeConfig);
impl EventEmitter<Saved> for WorktreeSetupDialog {}

pub struct WorktreeSetupDialog {
    /// The settings the form opened with, to tell whether the user changed any.
    opened: WorktreeConfig,
    copy: Entity<TextareaState>,
    setup: Entity<CodeEditor>,
    teardown: Entity<CodeEditor>,
    repo_scripts: bool,
    /// Which of the repository's scripts the main checkout has.
    repo_files: Vec<String>,
    _subscriptions: Vec<Subscription>,
}

impl WorktreeSetupDialog {
    pub fn new(
        config: WorktreeConfig,
        main_checkout: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let textarea = |value: String,
                        placeholder: &'static str,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .default_value(value)
                    .auto_grow(3, 12)
                    .placeholder(placeholder)
            })
        };
        let script = |value: String,
                      placeholder: &'static str,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
            cx.new(|cx| {
                CodeEditor::new(
                    value,
                    code_editor::Options::language("bash")
                        .lines(6)
                        .placeholder(placeholder),
                    window,
                    cx,
                )
            })
        };
        let copy = textarea(config.copy.join("\n"), ".env*", window, cx);
        let setup = script(config.setup.clone(), "npm install", window, cx);
        let teardown = script(config.teardown.clone(), "docker compose down", window, cx);
        fn redraw(
            _: &mut WorktreeSetupDialog,
            _: &Entity<TextareaState>,
            event: &InputEvent,
            _: &mut Window,
            cx: &mut Context<WorktreeSetupDialog>,
        ) {
            if let InputEvent::Change = event {
                cx.notify();
            }
        }
        fn script_event(
            this: &mut WorktreeSetupDialog,
            _: &Entity<CodeEditor>,
            event: &CodeEditorEvent,
            window: &mut Window,
            cx: &mut Context<WorktreeSetupDialog>,
        ) {
            match event {
                CodeEditorEvent::Changed => cx.notify(),
                CodeEditorEvent::Save => this.submit(window, cx),
            }
        }
        let subscriptions = vec![
            cx.subscribe_in(&copy, window, redraw),
            cx.subscribe_in(&setup, window, script_event),
            cx.subscribe_in(&teardown, window, script_event),
        ];
        let repo_files = [Hook::Setup, Hook::Teardown]
            .into_iter()
            .map(|hook| hooks::repo_script(main_checkout, hook))
            .filter(|path| path.is_file())
            .filter_map(|path| {
                path.strip_prefix(main_checkout)
                    .ok()
                    .map(|p| p.display().to_string())
            })
            .collect();
        Self {
            repo_scripts: config.repo_scripts,
            opened: config,
            copy,
            setup,
            teardown,
            repo_files,
            _subscriptions: subscriptions,
        }
    }

    fn config(&self, cx: &App) -> WorktreeConfig {
        let script = |input: &Entity<CodeEditor>| {
            let text = input.read(cx).text(cx).trim_end().to_string();
            if text.trim().is_empty() {
                String::new()
            } else {
                text
            }
        };
        WorktreeConfig {
            copy: self
                .copy
                .read(cx)
                .value()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect(),
            setup: script(&self.setup),
            teardown: script(&self.teardown),
            repo_scripts: self.repo_scripts,
        }
    }

    /// Why the form can't be saved yet, if it can't.
    fn invalid(&self, cx: &App) -> Option<String> {
        let config = self.config(cx);
        let patterns: Vec<&str> = config
            .copy
            .iter()
            .map(String::as_str)
            .filter(|line| !line.starts_with('#'))
            .collect();
        hooks::CopyMatcher::new(&patterns)
            .err()
            .map(|error| format!("{error:#}"))
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(problem) = self.invalid(cx) {
            window.push_notification(problem, cx);
            return;
        }
        cx.emit(Saved(self.config(cx)));
    }

    /// Opens `view` in a dialog that saves on Enter and asks before
    /// discarding unsaved changes.
    pub fn open(view: Entity<Self>, window: &mut Window, cx: &mut App) {
        window.open_movable_dialog(cx, "Worktree setup", move |dialog, _, _| {
            let submit = view.clone();
            let cancel = view.clone();
            dialog
                .w(crate::design::layout_px(640.))
                .child(view.clone())
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |dialog, cx| dialog.submit(window, cx));
                    false
                })
                .on_cancel(move |_, window, cx| {
                    cancel.update(cx, |dialog, cx| dialog.confirm_close(window, cx))
                })
        });
    }

    fn has_unsaved_changes(&self, cx: &App) -> bool {
        self.config(cx) != self.opened
    }

    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        window.open_movable_alert_dialog(cx, "Discard changes?", |alert, _, _| {
            alert
                .description("Your unsaved changes to the worktree setup will be lost.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .show_cancel(true)
                .on_ok(|_, window, cx| {
                    // Close this alert and the dialog under it.
                    window.close_dialog(cx);
                    window.close_dialog(cx);
                    false
                })
        });
        false
    }
}

impl Render for WorktreeSetupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let field_label = |text: &'static str| div().text_sm().font_medium().child(text);
        let hint = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let invalid = self.invalid(cx);
        let repo_hint = if self.repo_files.is_empty() {
            "The main checkout has neither script.".to_string()
        } else {
            format!("The main checkout has {}.", self.repo_files.join(" and "))
        };
        v_flex()
            .gap_3()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .child(hint(
                "Runs in each new ticket worktree before its agent starts; the ticket's \
conversation shows the output. Scripts run with sh -e in the worktree and get GIRARD_MAIN_PATH, \
GIRARD_WORKTREE_PATH, GIRARD_BRANCH, GIRARD_BASE_COMMIT, GIRARD_TARGET_BRANCH, GIRARD_TICKET_ID, \
GIRARD_TICKET_TITLE, GIRARD_PROJECT_ID, GIRARD_PROJECT_NAME and GIRARD_HOOK."
                    .into(),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Files to copy from the main checkout"))
                    .child(Textarea::new(&self.copy).w_full())
                    .child(hint(
                        "One pattern per line, like .gitignore: matches the main checkout's \
ignored files and folders, e.g. .env* or /config/local.json."
                            .into(),
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Setup script"))
                    .child(self.setup.clone())
                    .child(hint(
                        "Runs after the copies, e.g. cp \"$GIRARD_MAIN_PATH/.env\" . && npm install. \
If it fails, retry it or start the agent anyway."
                            .into(),
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Teardown script"))
                    .child(self.teardown.clone())
                    .child(hint(
                        "Runs before Girard removes the worktree, when the ticket is done or \
deleted. If it fails, the worktree stays until you retry or remove it anyway."
                            .into(),
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        crate::design::switch("worktree-repo-scripts")
                            .label("Use the repository's .girard/setup.sh and .girard/teardown.sh")
                            .checked(self.repo_scripts)
                            .small()
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.repo_scripts = *checked;
                                cx.notify();
                            })),
                    )
                    .child(hint(format!(
                        "Each runs from the ticket's checkout when the matching script above \
is empty. Turn it on only for repositories you trust. {repo_hint}"
                    ))),
            )
            .when_some(invalid.clone(), |d, invalid| {
                d.child(div().text_xs().text_color(theme.danger).child(invalid))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        crate::design::button("cancel-worktree-setup")
                            .secondary()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.confirm_close(window, cx) {
                                    window.close_dialog(cx)
                                }
                            })),
                    )
                    .child(
                        crate::design::button("save-worktree-setup")
                            .primary()
                            .label("Save")
                            .disabled(invalid.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
