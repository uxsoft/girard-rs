//! The form for a project's worktree hooks, as a timeline around the
//! agent's work: the ignored files new ticket worktrees get from the main
//! checkout, the setup script run in them, and the teardown script run
//! before they go. Each is a code editor.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, Theme, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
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
    copy: Entity<CodeEditor>,
    setup: Entity<CodeEditor>,
    teardown: Entity<CodeEditor>,
    repo_scripts: bool,
    /// Which of the repository's scripts the main checkout has.
    repo_files: Vec<String>,
    /// The patterns the main checkout's `.worktreeinclude` adds.
    include: Vec<String>,
    _subscriptions: Vec<Subscription>,
}

impl WorktreeSetupDialog {
    pub fn new(
        config: WorktreeConfig,
        main_checkout: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = |value: String,
                      language: Option<&str>,
                      lines: usize,
                      placeholder: &'static str,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut options = code_editor::Options::default()
                    .lines(lines)
                    .placeholder(placeholder);
                options.language = language.map(str::to_string);
                CodeEditor::new(value, options, window, cx)
            })
        };
        let copy = editor(
            config.copy.join("\n"),
            None,
            3,
            ".env*\n/config/local.json",
            window,
            cx,
        );
        let setup = editor(
            config.setup.clone(),
            Some("bash"),
            6,
            "npm install",
            window,
            cx,
        );
        let teardown = editor(
            config.teardown.clone(),
            Some("bash"),
            4,
            "docker compose down",
            window,
            cx,
        );
        fn edited(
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
            cx.subscribe_in(&copy, window, edited),
            cx.subscribe_in(&setup, window, edited),
            cx.subscribe_in(&teardown, window, edited),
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
            include: hooks::include_patterns(main_checkout),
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
                .text(cx)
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

    pub fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // The error shows under the patterns while it lasts.
        if self.invalid(cx).is_none() {
            cx.emit(Saved(self.config(cx)));
        }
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
        crate::confirm::discard_changes("Your edits to the worktree setup", window, cx);
        false
    }
}

/// What each variable a hook gets holds, for the Insert variable menu.
const VARIABLES: [(&str, &str); 11] = [
    ("GIRARD_MAIN_PATH", "the main checkout"),
    ("GIRARD_WORKTREE_PATH", "this worktree"),
    ("GIRARD_BRANCH", "the ticket's branch"),
    ("GIRARD_BASE_COMMIT", "the commit it branched from"),
    ("GIRARD_TARGET_BRANCH", "the branch it merges into"),
    ("GIRARD_PORT", "a port for this ticket, 10000–19999"),
    ("GIRARD_TICKET_ID", "the ticket's id"),
    ("GIRARD_TICKET_TITLE", "the ticket's title"),
    ("GIRARD_PROJECT_ID", "the project's id"),
    ("GIRARD_PROJECT_NAME", "the project's name"),
    ("GIRARD_HOOK", "setup or teardown"),
];

/// A menu of the variables that types the chosen one into `editor`.
fn insert_variable(id: &'static str, editor: Entity<CodeEditor>) -> impl IntoElement {
    crate::design::compact_button(id)
        .icon(Icon::new(Lucide::Braces))
        .label("Insert variable")
        .xsmall()
        .ghost()
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
            for (name, meaning) in VARIABLES {
                let editor = editor.clone();
                menu = menu.item(
                    PopupMenuItem::new(format!("${name}  ·  {meaning}")).on_click(
                        move |_, window, cx| {
                            editor.update(cx, |e, cx| e.insert(&format!("${name}"), window, cx));
                        },
                    ),
                );
            }
            menu
        })
}

/// A step of the timeline: its number on the line, its title (and
/// `action`), a note, and its editor.
fn step(
    number: &'static str,
    title: &'static str,
    note: &'static str,
    action: Option<AnyElement>,
    body: impl IntoElement,
    last: bool,
    theme: &Theme,
) -> Div {
    h_flex()
        .items_start()
        .gap_3()
        .child(
            v_flex()
                .items_center()
                .h_full()
                .child(
                    div()
                        .size(px(22.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.muted)
                        .text_xs()
                        .font_medium()
                        .child(number),
                )
                .when(!last, |d| {
                    d.child(div().w(px(1.)).flex_1().min_h(px(40.)).bg(theme.border))
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .pb_3()
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().text_sm().font_medium().child(title))
                        .children(action),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
                .child(body),
        )
}

impl Render for WorktreeSetupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let invalid = self.invalid(cx);
        let found = if self.repo_files.is_empty() {
            "none in the main checkout".to_string()
        } else {
            self.repo_files.join(", ")
        };
        v_flex()
            .gap_2()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .child(step(
                "1",
                "Copy files from the main checkout",
                "Its ignored files and folders, one pattern per line like .gitignore. A \
                 .worktreeinclude in the repository adds its own.",
                None,
                v_flex()
                    .gap_1()
                    .child(self.copy.clone())
                    .when_some(invalid.clone(), |d, invalid| {
                        d.child(div().text_xs().text_color(theme.danger).child(invalid))
                    })
                    .when(!self.include.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(format!(
                                    "From .worktreeinclude: {}",
                                    self.include.join(", ")
                                )),
                        )
                    }),
                false,
                &theme,
            ))
            .child(step(
                "2",
                "Set up",
                "Runs with sh -e in the new worktree. If it fails, retry it or start the agent \
                 anyway.",
                Some(
                    insert_variable("worktree-setup-variable", self.setup.clone())
                        .into_any_element(),
                ),
                self.setup.clone(),
                false,
                &theme,
            ))
            // Where the agent's work falls between the hooks.
            .child(
                h_flex()
                    .gap_3()
                    .pl(px(32.))
                    .pb_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Bot).size(px(14.)))
                    .child(
                        "The agent works on the ticket; its conversation shows the hooks' output",
                    ),
            )
            .child(step(
                "3",
                "Tear down",
                "Runs before Girard removes the worktree. If it fails, the worktree stays until \
                 you retry or remove it.",
                Some(
                    insert_variable("worktree-teardown-variable", self.teardown.clone())
                        .into_any_element(),
                ),
                self.teardown.clone(),
                true,
                &theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        crate::design::switch("worktree-repo-scripts", cx)
                            .checked(self.repo_scripts)
                            .xsmall()
                            .tooltip("Turn it on only for repositories you trust")
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.repo_scripts = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child("Use the repository's .girard/ scripts when these are empty"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(found),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .child(div().flex_1())
                    .child(
                        crate::design::button("cancel-worktree-setup")
                            .ghost()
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
                            .tooltip(if cfg!(target_os = "macos") {
                                "⌘Enter"
                            } else {
                                "Ctrl+Enter"
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::WorktreeSetupDialog;
    use crate::store::WorktreeConfig;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, Render, Styled as _, TestAppContext, Window, div,
    };

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    #[gpui_kit::test]
    fn the_editors_make_the_config(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            crate::code_editor::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        let temp = tempfile::tempdir().unwrap();
        let config = WorktreeConfig {
            copy: vec![".env*".into()],
            setup: "npm ci".into(),
            ..Default::default()
        };
        let view = cx.update(|window, cx| {
            cx.new(|cx| WorktreeSetupDialog::new(config.clone(), temp.path(), window, cx))
        });
        cx.update(|window, cx| {
            assert!(!view.read(cx).has_unsaved_changes(cx));
            let (copy, setup) = (view.read(cx).copy.clone(), view.read(cx).setup.clone());
            // Blank lines and spaces around patterns don't count.
            copy.update(cx, |e, cx| {
                e.replace_text("  .env*\n\n/config/local.json ", window, cx)
            });
            setup.update(cx, |e, cx| e.insert(" && echo $GIRARD_BRANCH", window, cx));
            let saved = view.read(cx).config(cx);
            assert_eq!(saved.copy, [".env*", "/config/local.json"]);
            assert!(saved.setup.contains("$GIRARD_BRANCH"), "{}", saved.setup);
            assert!(view.read(cx).has_unsaved_changes(cx));
            // A pattern that isn't one stops saving and says why.
            copy.update(cx, |e, cx| e.replace_text("[unclosed", window, cx));
            assert!(view.read(cx).invalid(cx).is_some());
        });
    }
}
