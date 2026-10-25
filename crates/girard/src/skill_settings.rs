//! The "Skills" settings tab: the global skills beside an editor for the
//! chosen one, and the Git remote they sync with.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::code_editor::{self, CodeEditor, CodeEditorEvent};
use crate::skills::{self, Skill, SkillHub};

/// Adding or editing a skill.
struct SkillForm {
    /// The skill being edited; `None` when adding one.
    editing: Option<String>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    body: Entity<CodeEditor>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct SkillSettings {
    hub: Entity<SkillHub>,
    form: Option<SkillForm>,
    /// The skill whose Delete button was pressed once and awaits confirmation.
    confirm_delete: Option<String>,
    error: Option<String>,
    /// The Git remote to connect to.
    remote: Entity<InputState>,
    /// The editor pane shows the sync settings instead of a skill.
    sync_open: bool,
    sync_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl SkillSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = skills::hub(cx);
        // Agents may have saved skills since the hub last looked.
        hub.update(cx, |hub, cx| hub.reload(cx));
        let observe = cx.observe(&hub, |_, _, cx| cx.notify());
        let remote =
            cx.new(|cx| InputState::new(window, cx).placeholder("git@github.com:you/skills.git"));
        Self {
            hub,
            form: None,
            confirm_delete: None,
            error: None,
            remote,
            sync_open: false,
            sync_error: None,
            _subscriptions: vec![observe],
        }
    }

    #[cfg(test)]
    pub(crate) fn try_select(
        &mut self,
        name: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(name.map(str::to_string), window, cx);
    }

    #[cfg(test)]
    pub(crate) fn selected(&self) -> Option<Option<String>> {
        self.form.as_ref().map(|f| f.editing.clone())
    }

    #[cfg(test)]
    pub(crate) fn form_error(&self) -> Option<String> {
        self.form.as_ref().and_then(|f| f.error.clone())
    }

    #[cfg(test)]
    pub(crate) fn type_description(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = &self.form {
            form.description
                .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let url = self.remote.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.sync_error = Some("Enter the repository's URL.".into());
            cx.notify();
            return;
        }
        self.sync_error = None;
        let task = self.hub.update(cx, |hub, cx| hub.connect(url, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sync_error = result.err().map(|e| format!("Couldn't connect: {e:#}"));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_sync(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let syncing = hub.syncing();
        let remote = hub.remote().map(str::to_string);
        let status = hub.status().to_string();
        let conflict = hub.conflict().is_some();
        let mut card = v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(Lucide::GitBranch).text_color(theme.muted_foreground))
                    .child(div().font_semibold().text_sm().child("Sync"))
                    .when(syncing, |d| d.child(Spinner::new().xsmall())),
            );
        match remote {
            None => {
                card = card
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        "Sync the skills folder with a Git repository to share skills \
                                 between computers. Local skills are committed and merged with \
                                 the repository's.",
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().child(
                                    Input::new(&self.remote)
                                        .small()
                                        .h(px(crate::design::CONTROL))
                                        .disabled(syncing),
                                ),
                            )
                            .child(
                                crate::design::button("skills-connect")
                                    .label(if syncing { "Connecting…" } else { "Connect" })
                                    .small()
                                    .primary()
                                    .disabled(syncing)
                                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                            ),
                    );
            }
            Some(url) => {
                card = card
                    .child(div().text_sm().truncate().child(url))
                    .when(!status.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(if conflict || status.starts_with("Sync failed") {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(status),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .when(conflict, |d| {
                                d.child(
                                    crate::design::button("skills-resolve")
                                        .label("Resolve in chat")
                                        .small()
                                        .primary()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.hub.update(cx, |h, cx| h.resolve_in_chat(cx))
                                        })),
                                )
                            })
                            .child(
                                crate::design::button("skills-sync-now")
                                    .label("Sync now")
                                    .small()
                                    .secondary()
                                    .disabled(syncing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.hub.update(cx, |h, cx| h.sync_now(cx))
                                    })),
                            )
                            .child(
                                crate::design::button("skills-disconnect")
                                    .label("Disconnect")
                                    .small()
                                    .ghost()
                                    .disabled(syncing)
                                    .tooltip("Stop syncing; the skills and their history stay")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let result = this.hub.update(cx, |h, cx| h.disconnect(cx));
                                        this.sync_error = result.err().map(|e| format!("{e:#}"));
                                        cx.notify();
                                    })),
                            ),
                    );
            }
        }
        card.when_some(self.sync_error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .into_any_element()
    }

    fn open_form(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = name.as_deref().and_then(|n| {
            self.hub
                .read(cx)
                .skills()
                .iter()
                .find(|s| s.name == n)
                .cloned()
        });
        let get = |f: fn(&Skill) -> String| existing.as_ref().map(f).unwrap_or_default();
        let (name_value, description_value, body_value) = (
            get(|s| s.name.clone()),
            get(|s| s.description.clone()),
            get(|s| s.body.clone()),
        );
        let name_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("release-notes")
                .default_value(name_value)
        });
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What the skill does and when to use it")
                .default_value(description_value)
        });
        let body = cx.new(|cx| {
            CodeEditor::new(
                body_value,
                code_editor::Options::language("markdown")
                    .lines(14)
                    .soft_wrap()
                    .placeholder("Markdown instructions"),
                window,
                cx,
            )
        });
        let clear = |this: &mut Self, cx: &mut Context<Self>| {
            if let Some(form) = &mut this.form
                && form.error.take().is_some()
            {
                cx.notify();
            }
        };
        let subscriptions = vec![
            cx.subscribe(&name_state, move |this, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    clear(this, cx)
                }
            }),
            cx.subscribe(&description, move |this, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    clear(this, cx)
                }
            }),
            cx.subscribe(&body, move |this, _, e: &CodeEditorEvent, cx| match e {
                CodeEditorEvent::Changed => clear(this, cx),
                CodeEditorEvent::Save => this.save(cx),
            }),
        ];
        self.form = Some(SkillForm {
            editing: name,
            name: name_state,
            description,
            body,
            error: None,
            _subscriptions: subscriptions,
        });
        self.confirm_delete = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_string();
        let description = form.description.read(cx).value().to_string();
        let body = form.body.read(cx).text(cx);
        let renamed = form.editing.clone().filter(|old| *old != name);
        let exists = self.hub.read(cx).skills().iter().any(|s| s.name == name);
        let result = if form.editing.as_deref() != Some(name.as_str()) && exists {
            Err(anyhow::anyhow!("A skill named {name} already exists."))
        } else {
            // A renamed skill keeps its supporting files.
            skills::change(cx, || match &renamed {
                Some(old) => skills::rename(old, &name, &description, &body).map(|_| ()),
                None => skills::save(&name, &description, &body).map(|_| ()),
            })
        };
        // The editor stays on the skill it saved.
        if let Some(form) = &mut self.form {
            match result {
                Ok(()) => {
                    form.editing = Some(name);
                    form.error = None;
                }
                Err(err) => form.error = Some(format!("{err:#}")),
            }
        }
        cx.notify();
    }

    /// Whether the editor holds changes its skill doesn't have yet.
    fn dirty(&self, cx: &App) -> bool {
        let Some(form) = &self.form else {
            return false;
        };
        let (name, description, body) = (
            form.name.read(cx).value(),
            form.description.read(cx).value(),
            form.body.read(cx).text(cx),
        );
        match &form.editing {
            None => !name.trim().is_empty() || !description.is_empty() || !body.is_empty(),
            Some(editing) => self
                .hub
                .read(cx)
                .skills()
                .iter()
                .find(|s| &s.name == editing)
                // SKILL.md ends its body with a newline the editor may not keep.
                .is_none_or(|s| {
                    s.name != name.trim()
                        || s.description != *description
                        || s.body.trim_end() != body.trim_end()
                }),
        }
    }

    /// Opens skill `name` (a new one for `None`) in the editor, unless it
    /// holds changes: those are saved or reverted first.
    fn select(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty(cx) {
            if let Some(form) = &mut self.form
                && form.editing != name
            {
                form.error = Some("Save or revert your changes first.".into());
                cx.notify();
            }
            return;
        }
        self.sync_open = false;
        self.open_form(name, window, cx);
    }

    fn report(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        self.error = result.err().map(|e| format!("{e:#}"));
        cx.notify();
    }

    /// The list of skills: an on/off dot and the name, the chosen one
    /// highlighted, then the sync state.
    fn render_list(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let selected = self
            .form
            .as_ref()
            .filter(|_| !self.sync_open)
            .and_then(|f| f.editing.clone());
        let adding = !self.sync_open && self.form.as_ref().is_some_and(|f| f.editing.is_none());
        let sync_label = match hub.remote() {
            None => "Not synced".to_string(),
            Some(_) if hub.syncing() => "Syncing…".to_string(),
            Some(_) => hub.status().to_string(),
        };
        v_flex()
            .w(px(200.))
            .flex_shrink_0()
            .gap_0p5()
            .child(
                h_flex()
                    .pb_1()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child("Skills"),
                    )
                    .child(
                        crate::design::compact_button("skill-add")
                            .icon(IconName::Plus)
                            .xsmall()
                            .ghost()
                            .tooltip("New skill")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.select(None, window, cx)),
                            ),
                    ),
            )
            .children(hub.skills().iter().map(|s| {
                let on = selected.as_deref() == Some(s.name.as_str());
                let name = s.name.clone();
                h_flex()
                    .id(SharedString::from(format!("skill-row-{}", s.name)))
                    .h(px(crate::design::CONTROL))
                    .px_2()
                    .gap_2()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(on, |d| d.bg(theme.sidebar_accent))
                    .when(!on, |d| {
                        d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                    })
                    .child(
                        div()
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(if s.enabled {
                                theme.success
                            } else {
                                theme.border
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .when(on, |d| d.font_medium())
                            .when(!s.enabled, |d| d.text_color(theme.muted_foreground))
                            .child(s.name.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select(Some(name.clone()), window, cx)
                    }))
            }))
            .when(adding, |d| {
                d.child(
                    h_flex()
                        .h(px(crate::design::CONTROL))
                        .px_2()
                        .gap_2()
                        .rounded(theme.radius)
                        .bg(theme.sidebar_accent)
                        .text_sm()
                        .font_medium()
                        .child(Icon::new(IconName::Plus).size(px(12.)))
                        .child("New skill"),
                )
            })
            .child(
                div().pt_3().child(
                    crate::design::compact_button("skills-sync")
                        .icon(Lucide::GitBranch)
                        .label(sync_label)
                        .xsmall()
                        .ghost()
                        .when(self.sync_open, |b| b.toggled(true))
                        .tooltip("Sync the skills with a Git repository")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sync_open = !this.sync_open;
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }

    /// The chosen skill, editable in place: name, on/off and its menu, the
    /// description agents decide from, and the instructions.
    fn render_editor(&self, form: &SkillForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let skill = form.editing.as_ref().and_then(|name| {
            self.hub
                .read(cx)
                .skills()
                .iter()
                .find(|s| &s.name == name)
                .cloned()
        });
        let dirty = self.dirty(cx);
        let header = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&form.name).small()))
            .when_some(skill.clone(), |d, s| {
                let toggle = s.name.clone();
                let folder = s.path.parent().map(|p| p.to_path_buf());
                let this = cx.entity().downgrade();
                let delete = s.name.clone();
                d.child(
                    crate::design::switch("skill-enabled")
                        .checked(s.enabled)
                        .small()
                        .label(if s.enabled { "On" } else { "Off" })
                        .tooltip("Listed in new sessions while on")
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            let result =
                                skills::change(cx, || skills::set_enabled(&toggle, *checked));
                            this.report(result, cx);
                        })),
                )
                .child(
                    crate::design::compact_button("skill-menu")
                        .icon(IconName::Ellipsis)
                        .xsmall()
                        .ghost()
                        .dropdown_menu(move |menu, _, _| {
                            let folder = folder.clone();
                            let (this, delete) = (this.clone(), delete.clone());
                            menu.when_some(folder, |menu, folder| {
                                menu.item(
                                    PopupMenuItem::new("Open folder")
                                        .icon(Icon::new(Lucide::FolderOpen))
                                        .on_click(move |_, _, _| crate::launch::open_url(&folder)),
                                )
                            })
                            .separator()
                            .item(
                                PopupMenuItem::new("Delete skill…")
                                    .icon(Icon::new(Lucide::Trash))
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |this, cx| {
                                            this.confirm_delete = Some(delete.clone());
                                            cx.notify();
                                        })
                                        .ok();
                                    }),
                            )
                        }),
                )
            });
        let confirm = skill
            .as_ref()
            .filter(|s| self.confirm_delete.as_deref() == Some(s.name.as_str()))
            .map(|s| {
                let delete = s.name.clone();
                h_flex()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(theme.danger.opacity(0.08))
                    .border_1()
                    .border_color(theme.danger.opacity(0.5))
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(format!("Delete {}? Its folder and files go too.", s.name)),
                    )
                    .child(
                        crate::design::compact_button("skill-keep")
                            .label("Keep")
                            .xsmall()
                            .secondary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::compact_button("skill-delete")
                            .label("Delete")
                            .xsmall()
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_delete = None;
                                let result = skills::change(cx, || skills::delete(&delete));
                                if result.is_ok() {
                                    this.form = None;
                                }
                                this.report(result, cx);
                            })),
                    )
            });
        let files = skill.as_ref().filter(|s| !s.files.is_empty()).map(|s| {
            let list = s.files.join("\n");
            h_flex()
                .id("skill-files")
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::File).size(px(12.)))
                .child(match s.files.len() {
                    1 => "1 file next to SKILL.md".to_string(),
                    n => format!("{n} files next to SKILL.md"),
                })
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(list.clone()).build(window, cx)
                })
        });
        let editing = form.editing.clone();
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .pl_4()
            .border_l_1()
            .border_color(theme.border)
            .child(header)
            .children(confirm)
            .child(
                v_flex()
                    .gap_1()
                    .child(Input::new(&form.description).small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("When to use it: agents read this line and decide whether to read the rest."),
                    ),
            )
            .child(div().min_h(px(240.)).child(form.body.clone()))
            .children(files)
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(dirty, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Unsaved changes"),
                        )
                    })
                    .child(
                        crate::design::button("skill-revert")
                            .label(if editing.is_some() { "Revert" } else { "Cancel" })
                            .small()
                            .secondary()
                            .disabled(editing.is_some() && !dirty)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if editing.is_some() {
                                    this.open_form(editing.clone(), window, cx)
                                } else {
                                    this.form = None;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::design::button("skill-save")
                            .label(if form.editing.is_some() { "Save" } else { "Add skill" })
                            .small()
                            .primary()
                            .disabled(!dirty)
                            .tooltip(if cfg!(target_os = "macos") { "⌘S" } else { "Ctrl+S" })
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SkillSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let first = self.hub.read(cx).skills().first().map(|s| s.name.clone());
        // The editor shows a skill whenever there is one to show.
        if self.form.is_none() && !self.sync_open && first.is_some() {
            cx.defer_in(window, move |this, window, cx| {
                if this.form.is_none() && !this.sync_open {
                    this.open_form(first.clone(), window, cx);
                }
            });
        }
        let pane = if self.sync_open {
            div()
                .flex_1()
                .min_w_0()
                .pl_4()
                .border_l_1()
                .border_color(theme.border)
                .child(self.render_sync(&theme, cx))
                .into_any_element()
        } else if let Some(form) = &self.form {
            self.render_editor(form, &theme, cx)
        } else {
            div()
                .flex_1()
                .pl_4()
                .border_l_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No skills yet. Start one with +, or let an agent write one for you.")
                .into_any_element()
        };
        let list = self.render_list(&theme, cx);
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(theme.muted_foreground).child(
                "Instructions agents read when a task fits. Turn a skill off to keep it \
                         out of new sessions.",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(h_flex().items_start().gap_4().child(list).child(pane))
    }
}
