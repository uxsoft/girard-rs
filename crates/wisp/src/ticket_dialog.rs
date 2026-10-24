use crate::{
    agent_picker::AgentPicker, harness_picker::HarnessPicker, harnesses, kanban::Ticket,
    model_picker::ModelPicker, movable_dialog::MovableDialogExt as _, provider_hub::ProviderHub,
    store::AgentSetup,
};
use agent_core::HarnessKind;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub struct TicketDialog {
    ticket: Ticket,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    hub: Entity<ProviderHub>,
    editing: bool,
    effort_notice: bool,
    /// The settings the form opened with, to tell whether the user changed any.
    opened: AgentSetup,
    _hub_subscription: Subscription,
}
pub struct Saved(pub Ticket);
impl EventEmitter<Saved> for TicketDialog {}
impl TicketDialog {
    pub fn new(
        mut ticket: Ticket,
        editing: bool,
        hub: Entity<ProviderHub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The agent's latest harness, model and effort.
        if let Some(id) = ticket.setup.agent.clone()
            && let Some(agents) = crate::agents::try_hub(cx)
            && let Some(config) = agents.read(cx).config(&id)
        {
            crate::agents::apply(&id, config, &mut ticket.setup, false).ok();
        }
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(ticket.title.clone())
                .placeholder("Ticket title")
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(ticket.prompt.clone())
                .auto_grow(5, 12)
                .placeholder("What should the agent work on?")
        });
        let subscription = cx.observe(&hub, |this, _, cx| {
            if this
                .hub
                .read(cx)
                .provider_connected(&this.ticket.setup.provider)
            {
                let caps = this.hub.read(cx).effort_capabilities(
                    this.ticket.setup.harness,
                    &this.ticket.setup.provider,
                    this.ticket.setup.model.as_deref(),
                );
                if caps.is_some() {
                    // Resetting an unsupported effort is not the user's change.
                    let untouched = this.ticket.setup.clone() == this.opened;
                    this.normalize_effort(cx);
                    if untouched {
                        this.opened = this.ticket.setup.clone();
                    }
                }
            }
            cx.notify();
        });
        Self {
            effort_notice: false,
            opened: ticket.setup.clone(),
            _hub_subscription: subscription,
            ticket,
            title,
            prompt,
            hub,
            editing,
        }
    }
    fn normalize_effort(&mut self, cx: &mut Context<Self>) {
        let caps = self.hub.read(cx).effort_capabilities(
            self.ticket.setup.harness,
            &self.ticket.setup.provider,
            self.ticket.setup.model.as_deref(),
        );
        if self
            .ticket
            .setup
            .effort
            .as_deref()
            .is_some_and(|e| !caps.as_ref().is_some_and(|c| c.supports(e)))
        {
            self.ticket.setup.effort = None;
            self.effort_notice = true;
        }
        cx.notify();
    }

    /// Picks agent `id` (or none): it sets the harness, model and effort.
    fn select_agent(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        match id {
            Some(id) => {
                let config =
                    crate::agents::try_hub(cx).and_then(|hub| hub.read(cx).config(&id).cloned());
                if let Some(config) = config {
                    crate::agents::apply(&id, &config, &mut self.ticket.setup, false).ok();
                    self.effort_notice = false;
                    self.normalize_effort(cx);
                }
            }
            None => self.ticket.setup.agent = None,
        }
        cx.notify();
    }

    fn select_harness(&mut self, kind: HarnessKind, cx: &mut Context<Self>) {
        self.ticket.setup.harness = kind;
        self.ticket.setup.mode = harnesses::get(kind).default_mode();
        if let Some(c) = self.hub.read(cx).default_choice(kind, None, None) {
            self.ticket.setup.provider = c.provider_id;
            self.ticket.setup.model = Some(c.model.id);
        } else {
            self.ticket.setup.model = None;
        }
        self.normalize_effort(cx);
        cx.notify();
    }
    /// Validates the form and emits [`Saved`]; the opener closes the dialog.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        let prompt = self.prompt.read(cx).value().trim().to_string();
        if title.is_empty() || prompt.is_empty() {
            window.push_notification("Enter a title and prompt.", cx);
            return;
        }
        if self
            .hub
            .read(cx)
            .provider_connected(&self.ticket.setup.provider)
        {
            self.normalize_effort(cx);
        }
        self.ticket.title = title;
        self.ticket.prompt = prompt;
        cx.emit(Saved(self.ticket.clone()));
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
                // Enter confirms the dialog; save instead of just closing it.
                // The `Saved` subscription closes it once the ticket is stored.
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |dialog, cx| dialog.submit(window, cx));
                    false
                })
                // Esc, the backdrop and the close button.
                .on_cancel(move |_, window, cx| {
                    cancel.update(cx, |dialog, cx| dialog.confirm_close(window, cx))
                })
        });
    }
    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        self.title.read(cx).value().trim() != self.ticket.title.trim()
            || self.prompt.read(cx).value().trim() != self.ticket.prompt.trim()
            || self.ticket.setup != self.opened
    }
    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        window.open_movable_alert_dialog(cx, "Discard changes?", |alert, _, _| {
            alert
                .description("Your unsaved changes to this ticket will be lost.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep editing")
                .show_cancel(true)
                .on_ok(|_, window, cx| {
                    // Close this alert and the ticket dialog under it.
                    window.close_dialog(cx);
                    window.close_dialog(cx);
                    false
                })
        });
        false
    }
}
impl Render for TicketDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let harness = self.ticket.setup.harness;
        let models = self.hub.read(cx).models_for(harness);
        let modes = harnesses::get(harness)
            .modes()
            .into_iter()
            .filter(|m| Some(m.id.clone()) != harnesses::get(harness).plan_mode())
            .collect::<Vec<_>>();
        let mode_label = modes
            .iter()
            .find(|m| m.id == self.ticket.setup.mode)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| self.ticket.setup.mode.clone());
        let agent_lock: Option<SharedString> = self.ticket.setup.agent.as_deref().map(|id| {
            let name = crate::agents::try_hub(cx)
                .and_then(|hub| hub.read(cx).config(id).map(|c| c.name.clone()))
                .unwrap_or_else(|| id.to_string());
            format!("Set by agent “{name}”").into()
        });
        let agent_picker = crate::agents::try_hub(cx).map(|agents| {
            AgentPicker::new(
                "ticket-agent",
                self.ticket.setup.agent.clone(),
                agents.read(cx),
            )
            .tooltip("Agent preset")
            .on_select({
                let weak = weak.clone();
                move |id, _, cx| {
                    weak.update(cx, |this, cx| this.select_agent(id, cx)).ok();
                }
            })
        });
        let model_picker = ModelPicker::new(
            "ticket-model",
            models,
            &self.ticket.setup.provider,
            self.ticket.setup.model.as_deref(),
        )
        .placeholder("Choose model")
        .disabled(agent_lock.is_some())
        .when_some(agent_lock.clone(), |p, lock| p.tooltip(lock))
        .on_select({
            let weak = weak.clone();
            move |choice, _, cx| {
                weak.update(cx, |this, cx| {
                    this.ticket.setup.provider = choice.provider_id.clone();
                    this.ticket.setup.model = Some(choice.model.id.clone());
                    this.normalize_effort(cx);
                    cx.notify();
                })
                .ok();
            }
        });
        let harness_picker = HarnessPicker::new("ticket-harness", Some(harness), self.hub.read(cx))
            .disabled(agent_lock.is_some())
            .when_some(agent_lock.clone(), |p, lock| p.tooltip(lock))
            .on_select({
                let weak = weak.clone();
                move |kind, _, cx| {
                    weak.update(cx, |this, cx| this.select_harness(kind, cx))
                        .ok();
                }
            });
        let effort = self
            .hub
            .read(cx)
            .effort_capabilities(
                harness,
                &self.ticket.setup.provider,
                self.ticket.setup.model.as_deref(),
            )
            .filter(|c| !c.levels.is_empty())
            .map(|caps| {
                let selected = self.ticket.setup.effort.clone();
                let label = selected
                    .as_deref()
                    .map(|e| caps.label(e))
                    .unwrap_or_else(|| "Default".into());
                let weak = cx.entity().downgrade();
                crate::design::button("ticket-effort")
                    .secondary()
                    .small()
                    .label(format!("Effort: {label}"))
                    .dropdown_caret(true)
                    .disabled(agent_lock.is_some())
                    .tooltip(
                        agent_lock
                            .clone()
                            .unwrap_or("Model effort for planning and execution".into()),
                    )
                    .dropdown_menu(move |mut menu, _, _| {
                        let weak_default = weak.clone();
                        menu = menu.item(
                            PopupMenuItem::new("Default")
                                .checked(selected.is_none())
                                .on_click(move |_, _, cx| {
                                    weak_default
                                        .update(cx, |this, cx| {
                                            this.ticket.setup.effort = None;
                                            this.effort_notice = false;
                                            cx.notify();
                                        })
                                        .ok();
                                }),
                        );
                        for level in &caps.levels {
                            let weak = weak.clone();
                            let id = level.id.clone();
                            menu = menu.item(
                                PopupMenuItem::new(level.label.clone())
                                    .checked(selected.as_deref() == Some(level.id.as_str()))
                                    .on_click(move |_, _, cx| {
                                        weak.update(cx, |this, cx| {
                                            this.ticket.setup.effort = Some(id.clone());
                                            this.effort_notice = false;
                                            this.normalize_effort(cx);
                                        })
                                        .ok();
                                    }),
                            );
                        }
                        menu
                    })
            });
        let field_label = |text: &'static str| div().text_sm().font_medium().child(text);
        let selected_mode = self.ticket.setup.mode.clone();
        v_flex().gap_3()
            // Cmd+Enter (Ctrl+Enter elsewhere) saves from anywhere in the form.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            .child(v_flex().gap_1().child(field_label("Title")).child(Input::new(&self.title)))
            // The prompt spans the dialog, so it widens as the dialog is resized.
            .child(v_flex().gap_1().child(field_label("Prompt")).child(Textarea::new(&self.prompt).w_full()))
            .child(h_flex().gap_2().flex_wrap()
                .children(agent_picker)
                .child(harness_picker)
                .child(model_picker)
                .children(effort)
                .child(crate::design::button("ticket-mode").secondary().small().label(format!("Execution: {mode_label}")).dropdown_caret(true).dropdown_menu(move |mut menu,_,_| {
                    for mode in &modes { let weak=weak.clone(); let id=mode.id.clone(); menu=menu.item(PopupMenuItem::new(mode.label.clone()).checked(mode.id == selected_mode).on_click(move |_,_,cx|{ weak.update(cx,|this,cx|{this.ticket.setup.mode=id.clone();cx.notify();}).ok(); })); } menu
                })))
            .when(self.effort_notice, |view| view.child(div().text_xs().text_color(cx.theme().muted_foreground).child("Effort reset to Default for this model.")))
            .child(div().text_xs().text_color(cx.theme().muted_foreground).child("Planning always starts in plan mode. Execution settings apply when you move to In Progress."))
            .child(h_flex().gap_2().justify_end()
                .child(crate::design::button("cancel-ticket").secondary().label("Cancel").on_click(cx.listener(|this,_,window,cx| if this.confirm_close(window,cx) { window.close_dialog(cx) })))
                .child(crate::design::button("save-ticket").primary().label(if self.editing { "Save" } else { "Add" }).tooltip(if cfg!(target_os = "macos") { "⌘Enter" } else { "Ctrl+Enter" }).on_click(cx.listener(|this,_,window,cx| this.submit(window,cx)))))
    }
}

#[cfg(test)]
mod tests {
    use super::TicketDialog;
    use crate::{kanban::Ticket, provider_hub::ProviderHub, store};
    use agent_core::HarnessKind;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, point, px, size,
    };

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn defaults() -> store::AgentSetup {
        store::AgentSetup {
            harness: HarnessKind::Codex,
            mode: "auto".into(),
            ..Default::default()
        }
    }

    fn open(
        cx: &mut TestAppContext,
        defaults: store::AgentSetup,
    ) -> (Entity<TicketDialog>, &mut VisualTestContext) {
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
        let view = cx.update(|window, cx| {
            let project = store::ProjectRecord::new("Project".into(), "/tmp".into());
            let ticket = Ticket::new(&project, "Title".into(), "Prompt".into(), defaults);
            let hub = cx.new(ProviderHub::empty);
            let view = cx.new(|cx| TicketDialog::new(ticket, true, hub, window, cx));
            TicketDialog::open(view.clone(), "Edit ticket", window, cx);
            view
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// How many dialogs are open: the ticket, and the alert over it.
    fn dialogs(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| {
            window.render_frame(cx);
            ["cancel-ticket", "ok"]
                .into_iter()
                .filter(|id| window.try_find(*id).is_some())
                .count()
        })
    }

    fn press(cx: &mut VisualTestContext, key: &str) {
        cx.update(|window, cx| window.press(key, cx));
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        });
        cx.run_until_parked();
    }

    fn edit_title(view: &Entity<TicketDialog>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let title = view.read(cx).title.clone();
            title.update(cx, |input, cx| {
                input.set_value(text.to_string(), window, cx)
            });
        });
    }

    #[gpui_kit::test]
    fn agents_set_the_ticket_setup(cx: &mut TestAppContext) {
        use crate::agents;
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let config = agents::AgentConfig {
            name: "Reviewer".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: Some("high".into()),
            wisp_tools: None,
            mcp_servers: None,
            skills: None,
            container: None,
        };
        let id = agents::create(config, None).unwrap();
        cx.update(agents::init);
        // A ticket saved with older agent settings opens with the agent's
        // latest ones, and that isn't a change of the user's.
        let stale = store::AgentSetup {
            agent: Some(id.clone()),
            model: Some("old-model".into()),
            ..defaults()
        };
        let (view, cx) = open(cx, stale);
        cx.update(|window, cx| {
            let setup = &view.read(cx).ticket.setup;
            assert_eq!(setup.harness, HarnessKind::ClaudeCode);
            assert_eq!(setup.model.as_deref(), Some("opus"));
            assert_eq!(setup.effort.as_deref(), Some("high"));
            assert!(!view.read(cx).has_unsaved_changes(cx));
            window.render_frame(cx);
            assert_eq!(window.find("ticket-agent").label(), Some("Reviewer"));
        });
        cx.update(|_, cx| view.update(cx, |this, cx| this.select_agent(None, cx)));
        cx.update(|_, cx| {
            let setup = &view.read(cx).ticket.setup;
            assert_eq!(setup.agent, None);
            // The pickers unlock with the agent's choices still in place.
            assert_eq!(setup.model.as_deref(), Some("opus"));
            assert!(view.read(cx).has_unsaved_changes(cx));
        });
        cx.update(|_, cx| view.update(cx, |this, cx| this.select_agent(Some(id.clone()), cx)));
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).ticket.setup.agent.as_deref(),
                Some(id.as_str())
            );
        });
    }

    #[gpui_kit::test]
    fn unchanged_ticket_closes_without_asking(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        // Whitespace around the text is trimmed on save, so it changes nothing.
        edit_title(&view, "  Title ", cx);
        press(cx, "escape");
        assert_eq!(dialogs(cx), 0);
    }

    #[gpui_kit::test]
    fn unsaved_changes_ask_before_closing(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        edit_title(&view, "Changed", cx);

        press(cx, "escape");
        assert_eq!(dialogs(cx), 2, "Esc asks instead of closing");
        click(cx, "cancel");
        assert_eq!(dialogs(cx), 1, "keep editing returns to the ticket");
        assert_eq!(
            cx.update(|_, cx| view.read(cx).title.read(cx).value().to_string()),
            "Changed"
        );

        click(cx, "cancel-ticket");
        assert_eq!(dialogs(cx), 2, "the Cancel button asks too");
        press(cx, "escape");
        assert_eq!(dialogs(cx), 1);

        let backdrop = point(px(20.), px(700.));
        cx.simulate_mouse_move(backdrop, None, Modifiers::default());
        cx.simulate_mouse_down(backdrop, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(backdrop, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(dialogs(cx), 2, "clicking outside asks too");

        click(cx, "ok");
        assert_eq!(dialogs(cx), 0, "discarding closes both");
    }

    #[gpui_kit::test]
    fn settings_count_as_changes(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        cx.update(|_, cx| {
            assert!(!view.read(cx).has_unsaved_changes(cx));
            view.update(cx, |dialog, _| dialog.ticket.setup.mode = "other".into());
            assert!(view.read(cx).has_unsaved_changes(cx));
            view.update(cx, |dialog, _| dialog.ticket.setup.mode = "auto".into());
            assert!(!view.read(cx).has_unsaved_changes(cx));
            view.update(cx, |dialog, cx| {
                dialog.select_harness(HarnessKind::ClaudeCode, cx)
            });
            assert!(view.read(cx).has_unsaved_changes(cx));
        });
    }

    #[gpui_kit::test]
    fn resetting_an_unsupported_effort_is_not_a_change(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(
            cx,
            store::AgentSetup {
                provider: providers::CHATGPT_ID.into(),
                model: Some("effort-model".into()),
                effort: Some("medium".into()),
                ..defaults()
            },
        );
        cx.update(|_, cx| {
            let hub = view.read(cx).hub.clone();
            hub.update(cx, |hub, cx| {
                hub.seed_effort_preview();
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).ticket.setup.effort, None);
            assert!(!view.read(cx).has_unsaved_changes(cx));
        });
    }
}
