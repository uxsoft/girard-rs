//! The form that creates and edits an automation: its name and instructions
//! as one Markdown document, and its project, schedule and whether it's on
//! as chips below.

use chrono::{Local, Utc};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    automations,
    code_editor::{self, CodeEditor, CodeEditorEvent},
    movable_dialog::MovableDialogExt as _,
    titled_doc, wakeups,
};

const WORDS: titled_doc::Words = titled_doc::Words {
    title: "name",
    body: "what the agent should do on every run",
};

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
    /// The name and instructions, as one Markdown document.
    document: Entity<CodeEditor>,
    schedule: Entity<InputState>,
    /// The cron field shows, for a schedule that isn't a preset.
    custom_schedule: bool,
    project_id: Option<String>,
    enabled: bool,
    /// Why the form couldn't be saved, shown until the user edits it.
    error: Option<String>,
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
        let document = cx.new(|cx| {
            CodeEditor::new(
                titled_doc::initial(&form.name, &form.instructions),
                code_editor::Options::language("markdown")
                    .lines(10)
                    .soft_wrap()
                    .borderless()
                    .placeholder("# Daily issue triage\n\nWhat should the agent do on every run?"),
                window,
                cx,
            )
        });
        let schedule = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(form.schedule.clone())
                .placeholder("0 9 * * 1-5")
        });
        let custom_schedule = !form.schedule.trim().is_empty()
            && !automations::PRESETS
                .iter()
                .any(|(_, e)| *e == form.schedule.trim());
        let subscriptions = vec![
            cx.subscribe_in(
                &document,
                window,
                |this, _, event, window, cx| match event {
                    CodeEditorEvent::Changed => {
                        this.error = None;
                        cx.notify();
                    }
                    CodeEditorEvent::Save => this.submit(window, cx),
                },
            ),
            // The next runs follow the schedule as it's typed.
            cx.subscribe_in(&schedule, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.error = None;
                    cx.notify();
                }
            }),
        ];
        Self {
            editing,
            project_id: form.project_id.clone(),
            enabled: form.enabled,
            opened: form,
            document,
            schedule,
            custom_schedule,
            error: None,
            projects,
            _subscriptions: subscriptions,
        }
    }

    /// The name and instructions, or what's missing from the document.
    fn parts(&self, cx: &App) -> Result<(String, String), String> {
        titled_doc::split(&self.document.read(cx).text(cx), &WORDS)
    }

    fn form(&self, cx: &App) -> AutomationForm {
        let (name, instructions) = self.parts(cx).unwrap_or_default();
        AutomationForm {
            name,
            schedule: self.schedule.read(cx).value().trim().to_string(),
            instructions,
            project_id: self.project_id.clone(),
            enabled: self.enabled,
        }
    }

    /// Why the form can't be saved yet, if it can't.
    fn invalid(&self, cx: &App) -> Option<String> {
        if let Err(error) = self.parts(cx) {
            return Some(error);
        }
        automations::parse_schedule(&self.form(cx).schedule).err()
    }

    /// Validates the form and emits [`AutomationDialogEvent::Saved`].
    pub fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(problem) = self.invalid(cx) {
            // A bad schedule needs its field to fix it.
            if self.parts(cx).is_ok() {
                self.custom_schedule = true;
            }
            self.error = Some(problem);
            cx.notify();
            return;
        }
        cx.emit(AutomationDialogEvent::Saved(self.form(cx)));
    }

    /// Opens `view` in a dialog that saves on Enter and asks before
    /// discarding unsaved changes.
    pub fn open(view: Entity<Self>, title: &'static str, window: &mut Window, cx: &mut App) {
        let document = view.read(cx).document.clone();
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
        // A new automation's name goes right after its "# ". The dialog took focus as
        // it opened, so this comes after.
        document.update(cx, |editor, cx| {
            if editor.text(cx) == titled_doc::START {
                editor.move_to_end(window, cx);
            }
        });
    }

    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        let opened = AutomationForm {
            name: self.opened.name.trim().to_string(),
            schedule: self.opened.schedule.trim().to_string(),
            instructions: self.opened.instructions.trim().to_string(),
            ..self.opened.clone()
        };
        // A document that doesn't read yet is changed unless it's as opened.
        let document = self.document.read(cx).text(cx);
        if self.parts(cx).is_err()
            && document.trim() != titled_doc::initial(&opened.name, &opened.instructions).trim()
        {
            return true;
        }
        self.form(cx) != opened
    }

    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        crate::confirm::Confirm::new("Discard changes?", "Discard")
            .item(
                gpui_kit::assets::IconName::FileText,
                "Your edits to this automation",
            )
            .cancel("Keep editing")
            .open(window, cx, |window, cx| {
                // Close this alert and the dialog under it.
                window.close_dialog(cx);
                window.close_dialog(cx);
                false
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

        let project_label = self
            .project_id
            .as_ref()
            .and_then(|id| self.projects.iter().find(|(p, _)| p == id))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| "No project".into());
        let projects = self.projects.clone();
        let selected = self.project_id.clone();
        let weak_project = weak.clone();
        let project_picker = crate::design::compact_button("automation-project")
            .icon(Icon::new(Lucide::Folder))
            .label(project_label)
            .xsmall()
            .ghost()
            .dropdown_caret(true)
            .tooltip(match &self.project_id {
                Some(_) => "Runs in the project's folder, with its Girard tools",
                None => "Runs in a folder of its own in Girard's data directory",
            })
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

        // The schedule by its preset's name; Custom shows the cron field.
        let current = self.schedule.read(cx).value().trim().to_string();
        let preset = automations::PRESETS
            .iter()
            .find(|(_, e)| *e == current)
            .map(|(label, _)| *label);
        let schedule_label = match (preset, current.is_empty()) {
            (Some(label), _) => label.to_string(),
            (None, true) => "Choose a schedule".to_string(),
            (None, false) => format!("Custom: {current}"),
        };
        let schedule = self.schedule.clone();
        let weak_schedule = weak.clone();
        let schedule_picker = crate::design::compact_button("automation-presets")
            .icon(Icon::new(Lucide::CalendarClock))
            .label(schedule_label)
            .xsmall()
            .ghost()
            .dropdown_caret(true)
            .tooltip("When it runs, in your time zone")
            .dropdown_menu(move |mut menu, _, _| {
                for &(label, expr) in automations::PRESETS {
                    let (schedule, weak) = (schedule.clone(), weak_schedule.clone());
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(preset == Some(label))
                            .on_click(move |_, window, cx| {
                                schedule.update(cx, |input, cx| {
                                    input.set_value(expr.to_string(), window, cx)
                                });
                                weak.update(cx, |this, cx| {
                                    this.custom_schedule = false;
                                    cx.notify();
                                })
                                .ok();
                            }),
                    );
                }
                let weak = weak_schedule.clone();
                menu.separator().item(
                    PopupMenuItem::new("Custom cron…")
                        .checked(preset.is_none() && !current.is_empty())
                        .on_click(move |_, _, cx| {
                            weak.update(cx, |this, cx| {
                                this.custom_schedule = true;
                                cx.notify();
                            })
                            .ok();
                        }),
                )
            });

        let unsaved = self.has_unsaved_changes(cx);
        let menu = self.editing.then(|| {
            let (run, delete) = (weak.clone(), weak.clone());
            crate::design::compact_button("automation-menu")
                .icon(IconName::Ellipsis)
                .xsmall()
                .ghost()
                .tooltip("Run now, delete")
                .dropdown_menu(move |menu, _, _| {
                    let (run, delete) = (run.clone(), delete.clone());
                    menu.item(
                        PopupMenuItem::new(if unsaved {
                            "Run now (save first)"
                        } else {
                            "Run now"
                        })
                        .icon(Icon::new(Lucide::Play))
                        .disabled(unsaved)
                        .on_click(move |_, _, cx| {
                            run.update(cx, |_, cx| cx.emit(AutomationDialogEvent::RunNow))
                                .ok();
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Delete automation…")
                            .icon(Icon::new(Lucide::Trash))
                            .on_click(move |_, _, cx| {
                                delete
                                    .update(cx, |_, cx| cx.emit(AutomationDialogEvent::Delete))
                                    .ok();
                            }),
                    )
                })
        });

        let next_runs = self.preview(cx);
        let save_key = if cfg!(target_os = "macos") {
            "⌘Enter"
        } else {
            "Ctrl+Enter"
        };
        let hint = || div().text_xs().text_color(theme.muted_foreground);

        v_flex()
            .gap_3()
            // Cmd+Enter (Ctrl+Enter elsewhere) saves from anywhere in the form.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .child(self.document.clone())
            .when(self.custom_schedule, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(div().text_sm().font_medium().child("Cron"))
                        .child(div().flex_1().child(Input::new(&self.schedule).small()))
                        .child(hint().child("minute hour day month weekday")),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(project_picker)
                    .child(schedule_picker)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .px_2()
                            .child(
                                crate::design::switch("automation-enabled")
                                    .checked(self.enabled)
                                    .xsmall()
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.enabled = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(div().text_xs().child(if self.enabled {
                                "On"
                            } else {
                                "Paused"
                            })),
                    )
                    .children(menu)
                    .child(div().flex_1())
                    .child(
                        crate::design::button("cancel-automation")
                            .ghost()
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
                            .label(if self.editing {
                                "Save"
                            } else {
                                "Add automation"
                            })
                            .tooltip(save_key)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .child(
                hint().child(match next_runs {
                    Ok(runs) if self.enabled => format!(
                        "The “# ” line is its name. Next runs: {runs}. Each run starts a fresh \
                     conversation."
                    ),
                    Ok(_) => {
                        "The “# ” line is its name. Paused: it won't run until you turn it on."
                            .to_string()
                    }
                    Err(_) => "The “# ” line is its name. Each run starts a fresh conversation."
                        .to_string(),
                }),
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
        open_form(cx, form(), editing)
    }

    fn open_form(
        cx: &mut TestAppContext,
        form: AutomationForm,
        editing: bool,
    ) -> (
        Entity<AutomationDialog>,
        Rc<RefCell<Vec<AutomationForm>>>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            crate::code_editor::init(cx);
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
            let view = cx.new(|cx| AutomationDialog::new(form, editing, projects, window, cx));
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
    fn the_document_names_the_automation(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, saved, cx) = open(cx, false);
        let write = |text: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let document = view.read(cx).document.clone();
                document.update(cx, |e, cx| e.replace_text(text.to_string(), window, cx));
            });
            cx.run_until_parked();
        };
        // No heading: nothing is saved, and the dialog says why.
        write("Triage\n\nTriage new issues.", cx);
        cx.update(|window, cx| view.update(cx, |d, cx| d.submit(window, cx)));
        assert!(saved.borrow().is_empty());
        cx.update(|_, cx| assert!(view.read(cx).error.as_ref().unwrap().contains("“# ”")));
        write("# Morning triage\n\nLabel new issues.\n", cx);
        cx.update(|_, cx| assert_eq!(view.read(cx).error, None, "editing clears it"));
        cx.update(|window, cx| view.update(cx, |d, cx| d.submit(window, cx)));
        assert_eq!(
            saved.borrow().as_slice(),
            [AutomationForm {
                name: "Morning triage".into(),
                instructions: "Label new issues.".into(),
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
            // Run now and Delete are in the menu of a saved automation.
            assert!(window.try_find("automation-menu").is_some());
        });
    }

    #[gpui_kit::test]
    fn a_new_automation_starts_at_its_name(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let blank = AutomationForm {
            name: String::new(),
            instructions: String::new(),
            ..form()
        };
        let (view, _, cx) = open_form(cx, blank, false);
        let text = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).document.read(cx).text(cx))
        };
        assert_eq!(text(cx), "# ");
        cx.update(|_, cx| assert!(!view.read(cx).has_unsaved_changes(cx)));
        cx.simulate_input("Triage");
        assert_eq!(text(cx), "# Triage");
        cx.update(|_, cx| assert!(view.read(cx).has_unsaved_changes(cx)));
    }
}
