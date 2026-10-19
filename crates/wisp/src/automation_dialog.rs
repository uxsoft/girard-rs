//! The form that creates and edits an automation: its name, project,
//! schedule and instructions.

use chrono::{Local, Utc};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{automations, movable_dialog::MovableDialogExt as _, wakeups};

/// What the form edits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutomationForm {
    pub name: String,
    pub schedule: String,
    pub instructions: String,
    pub project_id: Option<String>,
    pub enabled: bool,
}

impl AutomationForm {
    pub fn of(automation: &automations::Automation) -> Self {
        Self {
            name: automation.name.clone(),
            schedule: automation.schedule.clone(),
            instructions: automation.instructions.clone(),
            project_id: automation.project_id.clone(),
            enabled: automation.enabled,
        }
    }
}

pub enum AutomationDialogEvent {
    /// The form was submitted; the opener stores it and closes the dialog.
    Saved(AutomationForm),
    RunNow,
    Delete,
}

impl EventEmitter<AutomationDialogEvent> for AutomationDialog {}

pub struct AutomationDialog {
    /// Whether this edits an existing automation rather than adding one.
    editing: bool,
    /// The values the form opened with, to tell whether the user changed any.
    opened: AutomationForm,
    name: Entity<InputState>,
    schedule: Entity<InputState>,
    instructions: Entity<TextareaState>,
    project_id: Option<String>,
    enabled: bool,
    /// The projects to pick from, by id and name.
    projects: Vec<(String, String)>,
    _subscriptions: Vec<Subscription>,
}

impl AutomationDialog {
    pub fn new(
        form: AutomationForm,
        editing: bool,
        projects: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(form.name.clone())
                .placeholder("Daily issue triage")
        });
        let schedule = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(form.schedule.clone())
                .placeholder("0 9 * * 1-5")
        });
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(form.instructions.clone())
                .auto_grow(5, 14)
                .placeholder("What should the agent do on every run?")
        });
        // Redraw as the user types: the schedule preview and Save follow it.
        fn redraw<E>(
            _: &mut AutomationDialog,
            _: &Entity<E>,
            event: &InputEvent,
            _: &mut Window,
            cx: &mut Context<AutomationDialog>,
        ) {
            if let InputEvent::Change = event {
                cx.notify();
            }
        }
        let subscriptions = vec![
            cx.subscribe_in(&name, window, redraw),
            cx.subscribe_in(&schedule, window, redraw),
            cx.subscribe_in(&instructions, window, redraw),
        ];
        Self {
            editing,
            project_id: form.project_id.clone(),
            enabled: form.enabled,
            opened: form,
            name,
            schedule,
            instructions,
            projects,
            _subscriptions: subscriptions,
        }
    }

    fn form(&self, cx: &App) -> AutomationForm {
        AutomationForm {
            name: self.name.read(cx).value().trim().to_string(),
            schedule: self.schedule.read(cx).value().trim().to_string(),
            instructions: self.instructions.read(cx).value().trim().to_string(),
            project_id: self.project_id.clone(),
            enabled: self.enabled,
        }
    }

    /// Why the form can't be saved yet, if it can't.
    fn invalid(&self, cx: &App) -> Option<String> {
        let form = self.form(cx);
        if form.name.is_empty() {
            return Some("Enter a name.".into());
        }
        if let Err(error) = automations::parse_schedule(&form.schedule) {
            return Some(error);
        }
        if form.instructions.is_empty() {
            return Some("Enter the instructions.".into());
        }
        None
    }

    /// Validates the form and emits [`AutomationDialogEvent::Saved`].
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(problem) = self.invalid(cx) {
            window.push_notification(problem, cx);
            return;
        }
        cx.emit(AutomationDialogEvent::Saved(self.form(cx)));
    }

    /// Opens `view` in a dialog that saves on Enter and asks before
    /// discarding unsaved changes.
    pub fn open(view: Entity<Self>, title: &'static str, window: &mut Window, cx: &mut App) {
        window.open_movable_dialog(cx, title, move |dialog, _, _| {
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

    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        let opened = AutomationForm {
            name: self.opened.name.trim().to_string(),
            schedule: self.opened.schedule.trim().to_string(),
            instructions: self.opened.instructions.trim().to_string(),
            ..self.opened.clone()
        };
        self.form(cx) != opened
    }

    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        window.open_movable_alert_dialog(cx, "Discard changes?", |alert, _, _| {
            alert
                .description("Your unsaved changes to this automation will be lost.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .show_cancel(true)
                .on_ok(|_, window, cx| {
                    // Close this alert and the automation dialog under it.
                    window.close_dialog(cx);
                    window.close_dialog(cx);
                    false
                })
        });
        false
    }

    /// The next runs of the schedule as typed, or why it can't run.
    fn preview(&self, cx: &App) -> Result<String, String> {
        let runs = automations::next_runs(
            self.schedule.read(cx).value().as_ref(),
            Utc::now(),
            &Local,
            3,
        )?;
        Ok(runs
            .into_iter()
            .map(wakeups::format_local)
            .collect::<Vec<_>>()
            .join(" · "))
    }
}

impl Render for AutomationDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let weak = cx.entity().downgrade();
        let field_label = |text: &'static str| div().text_sm().font_medium().child(text);
        let hint = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };

        let project_label = self
            .project_id
            .as_ref()
            .and_then(|id| self.projects.iter().find(|(p, _)| p == id))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| "No project".into());
        let projects = self.projects.clone();
        let selected = self.project_id.clone();
        let weak_project = weak.clone();
        let project_picker = crate::design::button("automation-project")
            .secondary()
            .small()
            .label(project_label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let choices = std::iter::once((None, "No project".to_string())).chain(
                    projects
                        .iter()
                        .map(|(id, name)| (Some(id.clone()), name.clone())),
                );
                for (id, name) in choices {
                    let weak = weak_project.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(id == selected).on_click(
                        move |_, _, cx| {
                            weak.update(cx, |this, cx| {
                                this.project_id = id.clone();
                                cx.notify();
                            })
                            .ok();
                        },
                    ));
                }
                menu
            });

        let schedule = self.schedule.clone();
        let presets = crate::design::button("automation-presets")
            .secondary()
            .small()
            .label("Presets")
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for &(label, expr) in automations::PRESETS {
                    let schedule = schedule.clone();
                    menu = menu.item(PopupMenuItem::new(format!("{label}  ·  {expr}")).on_click(
                        move |_, window, cx| {
                            schedule.update(cx, |input, cx| {
                                input.set_value(expr.to_string(), window, cx)
                            });
                        },
                    ));
                }
                menu
            });
        let preview = match self.preview(cx) {
            Ok(runs) => hint(format!("Next runs: {runs}")),
            Err(error) => div().text_xs().text_color(theme.danger).child(error),
        };
        let project_hint = match &self.project_id {
            Some(_) => "Runs in the project's folder, with its Wisp tools.",
            None => "Runs in a folder of its own in Wisp's data directory.",
        };
        let invalid = self.invalid(cx);
        let unsaved = self.has_unsaved_changes(cx);

        v_flex()
            .gap_3()
            // Cmd+Enter (Ctrl+Enter elsewhere) saves from anywhere in the form.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Name"))
                    .child(Input::new(&self.name)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Project"))
                    .child(h_flex().child(project_picker))
                    .child(hint(project_hint.into())),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Schedule"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.schedule)))
                            .child(presets),
                    )
                    .child(hint(
                        "Cron: minute, hour, day of month, month, day of week, in your time zone."
                            .into(),
                    ))
                    .child(preview),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Instructions"))
                    .child(Textarea::new(&self.instructions).w_full())
                    .child(hint(
                        "Each run starts a fresh conversation. Pick the model and mode in the \
automation's chat."
                            .into(),
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Switch::new("automation-enabled")
                            .checked(self.enabled)
                            .small()
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.enabled = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child(if self.enabled { "Enabled" } else { "Paused" }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(self.editing, |row| {
                        row.child(
                            crate::design::button("delete-automation")
                                .danger()
                                .label("Delete")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(AutomationDialogEvent::Delete)
                                })),
                        )
                        .child(
                            crate::design::button("run-automation")
                                .secondary()
                                .icon(gpui_kit::assets::IconName::Play)
                                .label("Run now")
                                .disabled(unsaved)
                                .tooltip(if unsaved {
                                    "Save your changes first"
                                } else {
                                    "Run the saved instructions now"
                                })
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(AutomationDialogEvent::RunNow)
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        crate::design::button("cancel-automation")
                            .secondary()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.confirm_close(window, cx) {
                                    window.close_dialog(cx)
                                }
                            })),
                    )
                    .child(
                        crate::design::button("save-automation")
                            .primary()
                            .label(if self.editing { "Save" } else { "Add" })
                            .disabled(invalid.is_some())
                            .tooltip(invalid.unwrap_or_else(|| {
                                if cfg!(target_os = "macos") {
                                    "⌘Enter".into()
                                } else {
                                    "Ctrl+Enter".into()
                                }
                            }))
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{AutomationDialog, AutomationDialogEvent, AutomationForm};
    use crate::store;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, Render, Styled as _, TestAppContext,
        VisualTestContext, Window, div, px, size,
    };
    use std::{cell::RefCell, rc::Rc};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn form() -> AutomationForm {
        AutomationForm {
            name: "Triage".into(),
            schedule: "0 9 * * *".into(),
            instructions: "Triage new issues.".into(),
            project_id: None,
            enabled: true,
        }
    }

    fn open(
        cx: &mut TestAppContext,
        editing: bool,
    ) -> (
        Entity<AutomationDialog>,
        Rc<RefCell<Vec<AutomationForm>>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            cx.set_reduce_motion(true);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(1000.), px(800.)));
        let saved = Rc::new(RefCell::new(Vec::new()));
        let view = cx.update(|window, cx| {
            let projects = vec![("p1".to_string(), "Project".to_string())];
            let view = cx.new(|cx| AutomationDialog::new(form(), editing, projects, window, cx));
            let saved = saved.clone();
            cx.subscribe(&view, move |_, event: &AutomationDialogEvent, _| {
                if let AutomationDialogEvent::Saved(form) = event {
                    saved.borrow_mut().push(form.clone());
                }
            })
            .detach();
            AutomationDialog::open(view.clone(), "Edit automation", window, cx);
            view
        });
        cx.run_until_parked();
        (view, saved, cx)
    }

    fn set_schedule(view: &Entity<AutomationDialog>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let schedule = view.read(cx).schedule.clone();
            schedule.update(cx, |input, cx| {
                input.set_value(text.to_string(), window, cx)
            });
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn saves_valid_forms_only(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, saved, cx) = open(cx, false);
        set_schedule(&view, "every morning", cx);
        cx.update(|window, cx| {
            assert!(view.read(cx).invalid(cx).is_some());
            view.update(cx, |dialog, cx| dialog.submit(window, cx));
        });
        assert!(saved.borrow().is_empty());

        set_schedule(&view, " 0 9 * * 1-5 ", cx);
        cx.update(|window, cx| {
            view.update(cx, |dialog, cx| {
                dialog.project_id = Some("p1".into());
                dialog.enabled = false;
                dialog.submit(window, cx);
            })
        });
        assert_eq!(
            saved.borrow().as_slice(),
            [AutomationForm {
                schedule: "0 9 * * 1-5".into(),
                project_id: Some("p1".into()),
                enabled: false,
                ..form()
            }]
        );
    }

    #[gpui_kit::test]
    fn changes_are_tracked(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, _, cx) = open(cx, true);
        cx.update(|_, cx| assert!(!view.read(cx).has_unsaved_changes(cx)));
        set_schedule(&view, "0 10 * * *", cx);
        cx.update(|_, cx| assert!(view.read(cx).has_unsaved_changes(cx)));
        set_schedule(&view, "0 9 * * *", cx);
        cx.update(|_, cx| {
            assert!(!view.read(cx).has_unsaved_changes(cx));
            view.update(cx, |dialog, _| dialog.enabled = false);
            assert!(view.read(cx).has_unsaved_changes(cx));
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("run-automation").is_some());
            assert!(window.try_find("delete-automation").is_some());
        });
    }
}
