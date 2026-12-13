use crate::design::px;
use crate::{
    agent_picker::{self, AgentPicker, CustomPick},
    code_editor::{self, CodeEditor, CodeEditorEvent},
    harnesses,
    kanban::{
        Ticket, TicketAttachment,
        attachments::{self as ticket_files, MAX_ATTACHMENTS},
    },
    movable_dialog::MovableDialogExt as _,
    provider_hub::ProviderHub,
    store::AgentSetup,
    titled_doc,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};

const WORDS: titled_doc::Words = titled_doc::Words {
    title: "title",
    // A title alone will do: the agent gets that.
    body: None,
};

/// A ticket's title and prompt as one Markdown document; a new ticket's
/// starts with the title marker.
fn ticket_document(ticket: &Ticket) -> String {
    titled_doc::initial(&ticket.title, &ticket.prompt)
}

pub struct TicketDialog {
    ticket: Ticket,
    /// The title and prompt, as one Markdown document.
    document: Entity<CodeEditor>,
    /// Why the document can't be saved yet.
    error: Option<String>,
    hub: Entity<ProviderHub>,
    editing: bool,
    effort_notice: bool,
    /// The settings the form opened with, to tell whether the user changed any.
    opened: AgentSetup,
    /// The attachments the form opened with.
    opened_attachments: Vec<TicketAttachment>,
    /// The file copies this dialog made, deleted unless the ticket is saved.
    imported: Vec<PathBuf>,
    /// How many files or pictures are being imported.
    importing: usize,
    saved: bool,
    _subscriptions: Vec<Subscription>,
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
            crate::agents::apply(&id, config, &mut ticket.setup);
        }
        let document = cx.new(|cx| {
            CodeEditor::new(
                ticket_document(&ticket),
                code_editor::Options::language("markdown")
                    .grow(12)
                    .soft_wrap()
                    .borderless()
                    .placeholder("# Title\n\nWhat should the agent work on?"),
                window,
                cx,
            )
        });
        // Files or pictures pasted into the document are attached; text
        // goes in as usual.
        let weak = cx.entity().downgrade();
        document.update(cx, |editor, _| {
            editor.set_paste_handler(move |item, window, cx| {
                let Some(payload) = crate::attachments::clipboard_payload(item) else {
                    return false;
                };
                weak.update(cx, |this, cx| match payload {
                    crate::attachments::Payload::Paths(paths) => this.add_paths(paths, window, cx),
                    crate::attachments::Payload::Images(images) => {
                        this.add_images(images, window, cx)
                    }
                })
                .is_ok()
            })
        });
        let edited = cx.subscribe_in(
            &document,
            window,
            |this, _, event, window, cx| match event {
                CodeEditorEvent::Changed => {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
                CodeEditorEvent::Save => this.submit(window, cx),
            },
        );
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
                    this.normalize_for_model(cx);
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
            opened_attachments: ticket.attachments.clone(),
            imported: Vec::new(),
            importing: 0,
            saved: false,
            _subscriptions: vec![subscription, edited],
            ticket,
            document,
            error: None,
            hub,
            editing,
        }
    }
    /// Drops an effort or mode the ticket's model doesn't support.
    fn normalize_for_model(&mut self, cx: &mut Context<Self>) {
        let setup = &self.ticket.setup;
        let unsupported = self
            .hub
            .read(cx)
            .unsupported_modes(&setup.provider, setup.model.as_deref());
        self.ticket.setup.mode = harnesses::fit_mode(setup.harness, &setup.mode, &unsupported);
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
                    crate::agents::apply(&id, &config, &mut self.ticket.setup);
                    self.effort_notice = false;
                    self.normalize_for_model(cx);
                }
            }
            None => self.ticket.setup.agent = None,
        }
        cx.notify();
    }

    /// Picks a harness and model without an agent.
    fn select_custom(&mut self, pick: &CustomPick, cx: &mut Context<Self>) {
        agent_picker::apply_custom(&mut self.ticket.setup, pick);
        self.normalize_for_model(cx);
        cx.notify();
    }
    /// Opens the file picker and attaches what the user chooses.
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.add_paths(paths, window, cx))
                .ok();
        })
        .detach();
    }

    /// Attaches copies of the files at `paths`, as many as the ticket has
    /// room for; files it already has a copy of are skipped.
    pub fn add_paths(
        &mut self,
        mut paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.make_room(&mut paths, cx) {
            return;
        }
        let id = self.ticket.id.clone();
        let mut known: Vec<PathBuf> = self
            .ticket
            .attachments
            .iter()
            .filter_map(|a| a.source.clone())
            .collect();
        self.import(
            paths.len(),
            move || {
                paths
                    .iter()
                    .filter_map(|path| {
                        // Checked before copying, so a file dropped twice
                        // isn't copied twice.
                        let source = std::fs::canonicalize(path).ok();
                        if let Some(source) = source {
                            if known.contains(&source) {
                                return None;
                            }
                            known.push(source);
                        }
                        Some(ticket_files::import_path(&id, path))
                    })
                    .collect()
            },
            window,
            cx,
        );
    }

    fn add_images(&mut self, mut images: Vec<Image>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.make_room(&mut images, cx) {
            return;
        }
        self.import(
            images.len(),
            move || {
                images
                    .iter()
                    .map(|image| {
                        crate::attachments::import_clipboard_image(image).map(ticket_files::pasted)
                    })
                    .collect()
            },
            window,
            cx,
        );
    }

    /// Cuts `items` to the attachments the ticket still has room for, counting
    /// imports under way, and says so when some don't fit; `false` when none
    /// do.
    fn make_room<T>(&mut self, items: &mut Vec<T>, cx: &mut Context<Self>) -> bool {
        let room = MAX_ATTACHMENTS.saturating_sub(self.ticket.attachments.len() + self.importing);
        if items.len() > room {
            items.truncate(room);
            self.error = Some(format!(
                "A ticket can carry up to {MAX_ATTACHMENTS} attachments."
            ));
            cx.notify();
        }
        !items.is_empty()
    }

    /// Runs `import` of `count` items off the main thread and adds what it
    /// brings.
    fn import(
        &mut self,
        count: usize,
        import: impl FnOnce() -> Vec<anyhow::Result<TicketAttachment>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.importing += count;
        cx.spawn_in(window, async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { import() })
                .await;
            let copies: Vec<PathBuf> = results
                .iter()
                .filter_map(|r| r.as_ref().ok()?.owned_copy().map(Path::to_path_buf))
                .collect();
            let taken = this.update(cx, |this, cx| {
                this.importing = this.importing.saturating_sub(count);
                this.take_imports(results, cx)
            });
            // The dialog closed meanwhile: nothing keeps the copies.
            if taken.is_err() {
                ticket_files::discard(&copies);
            }
        })
        .detach();
    }

    fn take_imports(
        &mut self,
        results: Vec<anyhow::Result<TicketAttachment>>,
        cx: &mut Context<Self>,
    ) {
        let mut errors = Vec::new();
        for result in results {
            let attachment = match result {
                Ok(attachment) => attachment,
                Err(error) => {
                    errors.push(format!("{error:#}"));
                    continue;
                }
            };
            let copy = attachment.owned_copy().map(Path::to_path_buf);
            // Already attached (the same picture, or a copy of the same file),
            // or past the limit through another import.
            let fits = self.ticket.attachments.len() < MAX_ATTACHMENTS;
            if fits && ticket_files::push_unique(&mut self.ticket.attachments, attachment) {
                self.imported.extend(copy);
            } else if let Some(copy) = copy
                && !self.imported.contains(&copy)
            {
                ticket_files::discard(&[copy]);
            }
        }
        if !errors.is_empty() {
            self.error = Some(errors.join(" "));
        }
        cx.notify();
    }

    /// The ticket was stored with `kept`: the copies this dialog made and
    /// the user took out again go now, the others stay.
    pub fn mark_saved(&mut self, kept: &[TicketAttachment]) {
        self.saved = true;
        let saved = ticket_files::copies(kept);
        let unsaved: Vec<PathBuf> = self
            .imported
            .drain(..)
            .filter(|copy| !saved.contains(copy))
            .collect();
        ticket_files::discard(&unsaved);
    }

    /// The attachments, between the document and the footer.
    fn render_tray(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.ticket.attachments.is_empty() {
            return None;
        }
        let cards = self
            .ticket
            .attachments
            .iter()
            .enumerate()
            .map(|(ix, attachment)| {
                let id = ElementId::NamedInteger("ticket-attachment".into(), ix as u64);
                crate::chat::attachment_card_named(
                    id,
                    &attachment.file,
                    attachment.name.clone(),
                    attachment.description(),
                    false,
                )
                .on_remove(cx.listener(move |this, _, _, cx| {
                    if ix < this.ticket.attachments.len() {
                        this.ticket.attachments.remove(ix);
                        cx.notify();
                    }
                }))
                .into_any_element()
            });
        Some(
            gpui_kit::component::attachment::AttachmentGroup::new("ticket-attachments")
                .w_full()
                .with_edge_fade(cx.theme().background)
                .children(cards)
                .into_any_element(),
        )
    }
    /// Validates the form and emits [`Saved`]; the opener closes the dialog.
    pub fn submit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (title, prompt) = match titled_doc::split(&self.document.read(cx).text(cx), &WORDS) {
            Ok(parts) => parts,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        if self
            .hub
            .read(cx)
            .provider_connected(&self.ticket.setup.provider)
        {
            self.normalize_for_model(cx);
        }
        self.ticket.title = title;
        self.ticket.prompt = prompt;
        cx.emit(Saved(self.ticket.clone()));
    }
    /// Opens `view` in a dialog that saves on Enter and asks before
    /// discarding unsaved changes.
    pub fn open(view: Entity<Self>, title: &'static str, window: &mut Window, cx: &mut App) {
        let document = view.read(cx).document.clone();
        let editing = view.read(cx).editing;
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
        // A new ticket's title goes right after its "# ", and its prompt under a
        // title already typed. The dialog took focus as it opened, so this
        // comes after.
        document.update(cx, |editor, cx| {
            if !editing {
                editor.move_to_end(window, cx);
            }
        });
    }
    pub fn has_unsaved_changes(&self, cx: &App) -> bool {
        let text = self.document.read(cx).text(cx);
        let unchanged = match titled_doc::split(&text, &WORDS) {
            Ok((title, prompt)) => {
                title == self.ticket.title.trim() && prompt == self.ticket.prompt.trim()
            }
            // A new ticket's untouched document is no change.
            Err(_) => text.trim() == ticket_document(&self.ticket).trim(),
        };
        !unchanged
            || self.ticket.setup != self.opened
            || self.ticket.attachments != self.opened_attachments
    }
    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        crate::confirm::discard_changes("Your edits to this ticket", window, cx);
        false
    }
}
impl Drop for TicketDialog {
    fn drop(&mut self) {
        if !self.saved {
            ticket_files::discard(&self.imported);
        }
    }
}
impl Render for TicketDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let harness = self.ticket.setup.harness;
        let unsupported = self.hub.read(cx).unsupported_modes(
            &self.ticket.setup.provider,
            self.ticket.setup.model.as_deref(),
        );
        let modes = harnesses::modes_for(harness, &unsupported)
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
        let agent_picker = AgentPicker::new(
            "ticket-agent",
            self.ticket.setup.agent.clone(),
            crate::agents::try_hub(cx).as_ref(),
            cx,
        )
        .custom(self.hub.clone(), CustomPick::of(&self.ticket.setup))
        .when(self.ticket.setup.agent.is_some(), |p| {
            p.tooltip("Agent preset")
        })
        .on_select({
            let weak = weak.clone();
            move |id, _, cx| {
                weak.update(cx, |this, cx| this.select_agent(id, cx)).ok();
            }
        })
        .on_custom({
            let weak = weak.clone();
            move |pick, _, cx| {
                weak.update(cx, |this, cx| this.select_custom(pick, cx))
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
                crate::design::compact_button("ticket-effort")
                    .ghost()
                    .xsmall()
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
                                            this.normalize_for_model(cx);
                                        })
                                        .ok();
                                    }),
                            );
                        }
                        menu
                    })
            });
        let theme = cx.theme().clone();
        let brand = crate::design::brand(cx);
        let tray = self.render_tray(cx);
        let selected_mode = self.ticket.setup.mode.clone();
        let save_key = if cfg!(target_os = "macos") {
            "⌘Enter"
        } else {
            "Ctrl+Enter"
        };
        // A dialog resized taller or shorter stretches the document, keeping
        // the buttons at its bottom.
        v_flex()
            .relative()
            .size_full()
            .gap_3()
            .group("ticket-dialog")
            // Files dropped anywhere on the form are attached.
            .drag_over::<ExternalPaths>(|style, _, _, _| style)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_paths(paths.paths().to_vec(), window, cx)
            }))
            // Cmd+Enter (Ctrl+Enter elsewhere) saves from anywhere in the form.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx) {
                    cx.stop_propagation();
                    this.submit(window, cx);
                }
            }))
            // In the document the editor binds it to a newline first, which
            // would keep the key from reaching the form.
            .capture_action(cx.listener(
                |this, action: &gpui_kit::base::input::Enter, window, cx| {
                    if action.secondary {
                        cx.stop_propagation();
                        this.submit(window, cx);
                    }
                },
            ))
            .child(self.document.clone())
            .children(tray)
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            // How the ticket runs, as quiet chips beside the buttons.
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        crate::design::compact_button("ticket-attach")
                            .icon(gpui_kit::component::Icon::new(Lucide::Paperclip))
                            .label("Attach")
                            .xsmall()
                            .ghost()
                            .tooltip("Attach files, or paste or drop them here")
                            .on_click(cx.listener(|this, _, window, cx| this.pick(window, cx))),
                    )
                    .child(div().w_px().h(px(14.)).mx_0p5().bg(theme.border))
                    .child(agent_picker)
                    .children(effort)
                    .child(
                        crate::design::compact_button("ticket-mode")
                            .icon(gpui_kit::component::Icon::new(
                                gpui_kit::assets::IconName::Play,
                            ))
                            .label(format!("Then {mode_label}"))
                            .xsmall()
                            .ghost()
                            .dropdown_caret(true)
                            .tooltip("How it runs once you move it to In Progress")
                            .dropdown_menu(move |mut menu, _, _| {
                                for mode in &modes {
                                    let weak = weak.clone();
                                    let id = mode.id.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(mode.label.clone())
                                            .checked(mode.id == selected_mode)
                                            .on_click(move |_, _, cx| {
                                                weak.update(cx, |this, cx| {
                                                    this.ticket.setup.mode = id.clone();
                                                    cx.notify();
                                                })
                                                .ok();
                                            }),
                                    );
                                }
                                menu
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        crate::design::button("cancel-ticket")
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.confirm_close(window, cx) {
                                    window.close_dialog(cx)
                                }
                            })),
                    )
                    .child(
                        crate::design::button("save-ticket")
                            .primary()
                            .label(if self.editing { "Save" } else { "Add ticket" })
                            .tooltip(save_key)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
            .when(self.effort_notice, |view| {
                view.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Effort reset to Default for this model."),
                )
            })
            // Last, to cover the form: says what a drop does while files
            // hover over it.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .invisible()
                    .group_drag_over::<ExternalPaths>("ticket-dialog", |s| s.visible())
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(theme.radius_lg)
                    .border_2()
                    .border_color(brand.accent)
                    .bg(theme.background.opacity(0.92))
                    .text_sm()
                    .text_color(brand.accent_text)
                    .child(gpui_kit::component::Icon::new(Lucide::Paperclip).xsmall())
                    .child("Drop to attach"),
            )
            .into_any_element()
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
        open_ticket(cx, defaults, "Title", "Prompt")
    }

    fn open_ticket<'a>(
        cx: &'a mut TestAppContext,
        defaults: store::AgentSetup,
        title: &str,
        prompt: &str,
    ) -> (Entity<TicketDialog>, &'a mut VisualTestContext) {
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
        let view = cx.update(|window, cx| {
            let project = store::ProjectRecord::new("Project".into(), "/tmp".into());
            let editing = !title.is_empty();
            let ticket = Ticket::new(&project, title.into(), prompt.into(), defaults);
            let hub = cx.new(ProviderHub::empty);
            let view = cx.new(|cx| TicketDialog::new(ticket, editing, hub, window, cx));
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
            ["cancel-ticket", "confirm-ok"]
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
            let document = view.read(cx).document.clone();
            document.update(cx, |editor, cx| {
                editor.replace_text(format!("# {text}\n\nPrompt"), window, cx)
            });
        });
    }

    fn edit_document(view: &Entity<TicketDialog>, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let document = view.read(cx).document.clone();
            document.update(cx, |editor, cx| editor.replace_text(text, window, cx));
        });
    }

    fn title(view: &Entity<TicketDialog>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            crate::titled_doc::split(&view.read(cx).document.read(cx).text(cx), &super::WORDS)
                .unwrap()
                .0
        })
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
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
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
    fn a_document_without_a_title_says_so(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        cx.update(|window, cx| {
            let document = view.read(cx).document.clone();
            document.update(cx, |editor, cx| {
                editor.replace_text("Fix the board\n\nMove cards", window, cx)
            });
            view.update(cx, |dialog, cx| dialog.submit(window, cx));
            assert!(view.read(cx).error.as_ref().unwrap().contains("# "));
            // Typing clears it.
            document.update(cx, |editor, cx| {
                editor.replace_text("# Fix the board\n\nMove cards", window, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).error, None));
    }

    #[gpui_kit::test]
    fn a_new_ticket_starts_at_its_title(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open_ticket(cx, defaults(), "", "");
        let text = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| view.read(cx).document.read(cx).text(cx))
        };
        assert_eq!(text(cx), "# ");
        cx.simulate_input("Fix it");
        assert_eq!(text(cx), "# Fix it");
        // Typing a title is a change; the marker alone isn't.
        assert!(cx.update(|_, cx| view.read(cx).has_unsaved_changes(cx)));
        edit_document(&view, "# ", cx);
        press(cx, "escape");
        assert_eq!(dialogs(cx), 0);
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
        click(cx, "confirm-cancel");
        assert_eq!(dialogs(cx), 1, "keep editing returns to the ticket");
        assert_eq!(title(&view, cx), "Changed");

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

        click(cx, "confirm-ok");
        assert_eq!(dialogs(cx), 0, "discarding closes both");
    }

    #[gpui_kit::test]
    fn attachments_are_changes_and_unsaved_copies_go(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let source = temp.path().join("crash.log");
        std::fs::write(&source, "panic").unwrap();
        let (view, cx) = open(cx, defaults());
        let id = cx.update(|_, cx| view.read(cx).ticket.id.clone());
        let attachment = crate::kanban::attachments::import_path(&id, &source).unwrap();
        let copy = attachment.path().to_path_buf();
        // The same file dropped twice comes back as two copies.
        let again = crate::kanban::attachments::import_path(&id, &source).unwrap();
        let second = again.path().to_path_buf();
        view.update(cx, |dialog, cx| {
            dialog.take_imports(vec![Ok(attachment), Ok(again)], cx)
        });
        cx.update(|_, cx| {
            let dialog = view.read(cx);
            assert_eq!(dialog.ticket.attachments.len(), 1, "the same file once");
            assert!(dialog.has_unsaved_changes(cx));
        });
        assert!(copy.exists());
        assert!(!second.exists(), "the second copy goes at once");

        press(cx, "escape");
        assert_eq!(
            dialogs(cx),
            2,
            "an attachment is a change to keep or discard"
        );
        click(cx, "confirm-ok");
        assert_eq!(dialogs(cx), 0);
        drop(view);
        // Frames drawn with the dialog let go of it.
        for _ in 0..2 {
            cx.update(|window, cx| window.render_frame(cx));
        }
        cx.run_until_parked();
        assert!(!copy.exists(), "a ticket that wasn't saved keeps no copies");
    }

    #[gpui_kit::test]
    fn only_the_room_left_is_imported(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        view.update(cx, |dialog, cx| {
            let max = crate::kanban::attachments::MAX_ATTACHMENTS;
            for n in 0..max - 2 {
                dialog
                    .ticket
                    .attachments
                    .push(crate::kanban::attachments::pasted(
                        store::SavedAttachment::File {
                            path: format!("/x/{n}.png").into(),
                        },
                    ));
            }
            dialog.importing = 1;
            let mut dropped: Vec<u32> = (0..200).collect();
            assert!(dialog.make_room(&mut dropped, cx));
            assert_eq!(dropped, [0], "one place left besides the import under way");
            assert!(dialog.error.as_deref().unwrap().contains("up to"));
            dialog.importing = 2;
            assert!(!dialog.make_room(&mut vec![1], cx), "no room at all");
        });
    }

    #[gpui_kit::test]
    fn ctrl_enter_saves(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        let saved = std::rc::Rc::new(std::cell::Cell::new(false));
        cx.update(|_, cx| {
            let saved = saved.clone();
            cx.subscribe(&view, move |_, _: &super::Saved, _| saved.set(true))
                .detach();
        });
        cx.update(|window, cx| {
            let document = view.read(cx).document.clone();
            document.update(cx, |editor, cx| editor.focus(window, cx));
        });
        let key = if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        press(cx, key);
        assert!(saved.get(), "saves from the document");
        let text = cx.update(|_, cx| view.read(cx).document.read(cx).text(cx));
        assert_eq!(text, "# Title\n\nPrompt", "without a newline");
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
                dialog.select_custom(
                    &crate::agent_picker::CustomPick {
                        harness: HarnessKind::ClaudeCode,
                        provider: "claude".into(),
                        model: Some("opus".into()),
                    },
                    cx,
                )
            });
            assert!(view.read(cx).has_unsaved_changes(cx));
        });
    }

    #[gpui_kit::test]
    fn a_taller_dialog_grows_the_document(cx: &mut TestAppContext) {
        use gpui_kit::{Bounds, ParentElement as _, Pixels, component::WindowExt as _};
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().into());
        let (view, cx) = open(cx, defaults());
        // The dialog and its save button, with the dialog as tall as the
        // edges were dragged to, or as its content when `None`.
        let mut measure = |height: Option<f32>| -> (Bounds<Pixels>, Bounds<Pixels>) {
            let view = view.clone();
            cx.update(|window, cx| {
                window.close_all_dialogs(cx);
                window.open_dialog(cx, move |dialog, _, _| {
                    let dialog = dialog.w(px(640.)).child(view.clone());
                    match height {
                        Some(height) => dialog.h(px(height)),
                        None => dialog,
                    }
                });
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            });
            let dialog = cx.debug_bounds("dialog-0").unwrap();
            let save = cx.update(|window, _| window.find("save-ticket").bounds());
            (dialog, save)
        };
        let (natural, natural_save) = measure(None);
        let (tall, tall_save) = measure(Some(700.));
        assert!(tall.size.height > natural.size.height + px(100.));
        // The buttons follow the bottom edge, so the document took the room.
        let gap = |dialog: Bounds<Pixels>, save: Bounds<Pixels>| dialog.bottom() - save.bottom();
        assert!(
            (gap(tall, tall_save) - gap(natural, natural_save)).abs() < px(1.),
            "the save button stays as far from the bottom: {natural:?} {natural_save:?}, \
             {tall:?} {tall_save:?}"
        );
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
