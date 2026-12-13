//! The quick ticket bar (Cmd/Ctrl+N): one line adds a ticket from anywhere.

use super::*;
use crate::design::px;
use crate::design::{KeyOn, key_hint};
use crate::kanban::Stage;
use gpui_kit::component::{
    button::Button, kbd::Kbd, menu::PopupMenuItem, notification::Notification,
};

/// The bar: a title, and the project it goes to.
pub(super) struct QuickTicket {
    input: Entity<InputState>,
    project: String,
    workspace: WeakEntity<Workspace>,
}

impl QuickTicket {
    fn title(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    /// Adds the ticket to `stage` and closes the bar.
    fn add(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title(cx);
        if title.is_empty() {
            return;
        }
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        // The bar is updating, and the dialog's closing may draw it.
        cx.defer_in(window, move |_, window, cx| {
            workspace
                .update(cx, |w, cx| {
                    w.add_quick_ticket(&project, title, stage, window, cx)
                })
                .ok();
        });
    }

    /// Goes on in the ticket's form, with the title typed so far.
    fn details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title(cx);
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        cx.defer_in(window, move |_, window, cx| {
            window.close_dialog(cx);
            workspace
                .update(cx, |w, cx| {
                    w.edit_ticket_titled(&project, None, title, window, cx)
                })
                .ok();
        });
    }

    fn project_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let projects: Vec<(String, String)> = self
            .workspace
            .upgrade()
            .map(|w| {
                let w = w.read(cx);
                let projects = w.sorted_projects().into_iter();
                projects.map(|p| (p.id.clone(), p.name.clone())).collect()
            })
            .unwrap_or_default();
        let chosen = projects
            .iter()
            .find(|(id, _)| *id == self.project)
            .map(|(_, name)| name.clone())
            .unwrap_or_default();
        let (bar, current) = (cx.weak_entity(), self.project.clone());
        crate::design::compact_button("quick-ticket-project")
            .secondary()
            .small()
            .label(chosen)
            .dropdown_caret(true)
            .tooltip("The ticket's project")
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &projects {
                    let (bar, id) = (bar.clone(), id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(id == current)
                            .on_click(move |_, window, cx| {
                                bar.update(cx, |bar, cx| {
                                    bar.project = id.clone();
                                    let input = bar.input.clone();
                                    cx.defer_in(window, move |_, window, cx| {
                                        input.update(cx, |input, cx| input.focus(window, cx));
                                    });
                                    cx.notify();
                                })
                                .ok();
                            }),
                    );
                }
                menu
            })
    }
}

impl Render for QuickTicket {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let os = cx.platform_info().os;
        let hint = |key: String, does: &'static str, cx: &App| {
            h_flex()
                .gap_1p5()
                .child(key_hint(key, KeyOn::Plain, cx))
                .child(does)
        };
        let key = |keys: &str| Kbd::format(&crate::keystroke(keys, os).unwrap());
        v_flex()
            .id("quick-ticket")
            .w_full()
            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                cx.stop_propagation();
                let stage = if enter.secondary {
                    Stage::Todo
                } else {
                    Stage::Backlog
                };
                this.add(stage, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                cx.stop_propagation();
                this.details(window, cx);
            }))
            .child(
                h_flex()
                    .gap_2()
                    .pl_3()
                    .pr_2()
                    .py_2()
                    .child(
                        Icon::new(Lucide::Plus)
                            .size(px(16.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).appearance(false)),
                    )
                    .child(self.project_picker(cx)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint(key("enter"), "Backlog", cx))
                    .child(hint(key("secondary-enter"), "To Do", cx))
                    .child(hint(key("tab"), "Add a prompt", cx))
                    .child(div().flex_1())
                    .child(hint(key("escape"), "Close", cx)),
            )
    }
}

impl Workspace {
    /// Opens the quick ticket bar for the current project, or closes it.
    pub(crate) fn new_ticket(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .quick_ticket
            .as_ref()
            .is_some_and(|bar| bar.upgrade().is_some())
        {
            window.close_dialog(cx);
            return;
        }
        if window.has_active_dialog(cx) {
            return;
        }
        let project = self
            .open_project(cx)
            .filter(|id| self.project(id).is_some())
            .or_else(|| self.sorted_projects().first().map(|p| p.id.clone()));
        match project {
            Some(project) => self.open_quick_ticket(project, window, cx),
            None => window.push_notification("Add a project first.", cx),
        }
    }

    /// Opens the quick ticket bar with `project` chosen.
    pub(super) fn open_quick_ticket(
        &mut self,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("What needs doing?"));
        let workspace = cx.weak_entity();
        let view = cx.new(|_| QuickTicket {
            input: input.clone(),
            project,
            workspace,
        });
        // Only the dialog holds the view: it lives while the bar is open.
        self.quick_ticket = Some(view.downgrade());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(560.))
                .margin_top(px(80.))
                .close_button(false)
                .p_0()
                .min_h(px(0.))
                .child(view.clone())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn add_quick_ticket(
        &mut self,
        project: &str,
        title: String,
        stage: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.project(project).map(|p| p.name.clone()) else {
            return;
        };
        let Some((id, blocked)) = self.create_ticket(project, title, stage, window, cx) else {
            return;
        };
        window.close_dialog(cx);
        let column = if blocked.is_some() {
            Stage::Backlog
        } else {
            stage
        };
        let mut said = format!("Added to {name}'s {}", column.label());
        if let Some(reason) = blocked {
            said = format!("{said}, not {}. {reason}.", stage.label());
        }
        let workspace = cx.weak_entity();
        let added = Notification::success(said)
            .action(move |_, _, cx| {
                let (workspace, id) = (workspace.clone(), id.clone());
                Button::new("open-added-ticket")
                    .small()
                    .ghost()
                    .label("Open")
                    .on_click(cx.listener(move |note, _, window, cx| {
                        note.dismiss(window, cx);
                        workspace
                            .update(cx, |w, cx| w.open_ticket(&id, window, cx))
                            .ok();
                    }))
            })
            .autohide(true);
        window.push_notification(added, cx);
    }
}
