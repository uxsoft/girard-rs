//! The "Skills" settings tab: the global skills sessions are told about, with
//! a form to add or edit one, and the Git remote they sync with.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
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
            sync_error: None,
            _subscriptions: vec![observe],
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
        match result {
            Ok(()) => self.form = None,
            Err(err) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    fn report(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        self.error = result.err().map(|e| format!("{e:#}"));
        cx.notify();
    }

    fn render_skill(
        &self,
        s: &Skill,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = s.name.clone();
        let btn = |suffix: &str| SharedString::from(format!("skill-{suffix}-{name}"));
        let (toggle, edit, delete) = (name.clone(), name.clone(), name.clone());
        let folder = s.path.parent().map(|p| p.to_path_buf());
        let files = (!s.files.is_empty()).then(|| {
            let count = s.files.len();
            let list = s.files.join("\n");
            div()
                .id(btn("files"))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if count == 1 {
                    "1 supporting file".to_string()
                } else {
                    format!("{count} supporting files")
                })
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(list.clone()).build(window, cx)
                })
        });
        let confirming = self.confirm_delete.as_deref() == Some(name.as_str());
        h_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(Icon::new(Lucide::BookOpen).text_color(theme.muted_foreground))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().font_semibold().text_sm().child(s.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(s.description.clone()),
                    )
                    .children(files),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        crate::design::switch(btn("enabled"))
                            .checked(s.enabled)
                            .small()
                            .tooltip(if s.enabled { "Enabled" } else { "Disabled" })
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let result =
                                    skills::change(cx, || skills::set_enabled(&toggle, *checked));
                                this.report(result, cx);
                            })),
                    )
                    .when_some(folder, |d, folder| {
                        d.child(
                            crate::design::compact_button(btn("folder"))
                                .icon(Lucide::FolderOpen)
                                .xsmall()
                                .ghost()
                                .tooltip("Open folder")
                                .on_click(move |_, _, _| crate::launch::open_url(&folder)),
                        )
                    })
                    .child(
                        crate::design::compact_button(btn("edit"))
                            .label("Edit")
                            .xsmall()
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(edit.clone()), window, cx)
                            })),
                    )
                    .child(
                        crate::design::compact_button(btn("remove"))
                            .map(|b| {
                                if confirming {
                                    b.label("Confirm delete").danger()
                                } else {
                                    b.icon(IconName::Delete).ghost().tooltip("Delete skill")
                                }
                            })
                            .xsmall()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.confirm_delete.as_deref() == Some(delete.as_str()) {
                                    this.confirm_delete = None;
                                    let result = skills::change(cx, || skills::delete(&delete));
                                    this.report(result, cx);
                                } else {
                                    this.confirm_delete = Some(delete.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_form(&self, form: &SkillForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        v_flex()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.ring)
            .child(
                div()
                    .font_semibold()
                    .text_sm()
                    .child(if form.editing.is_some() {
                        "Edit skill"
                    } else {
                        "Add skill"
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Name"))
                    .child(Input::new(&form.name).small().h(px(crate::design::CONTROL))),
            )
            .child(
                h_flex().gap_1().child(label("Description")).child(
                    Input::new(&form.description)
                        .small()
                        .h(px(crate::design::CONTROL)),
                ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_start()
                    .child(label("Instructions").pt_1())
                    .child(div().flex_1().min_w_0().child(form.body.clone())),
            )
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::design::button("skill-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::button("skill-save")
                            .label(if form.editing.is_some() {
                                "Save"
                            } else {
                                "Add skill"
                            })
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SkillSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let skills = self.hub.read(cx).skills().to_vec();
        let form = self.form.take();
        let mut list = v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Enabled skills are listed in each new session's context, and agents read \
                 a skill's files when it fits the task. Assistants and agent presets pick which \
                 skills they use; a skill an agent creates is on for it until you turn it off. \
                 Skills are stored in {}, with any supporting files next to SKILL.md.",
                        skills::dir().display()
                    )),
            )
            .child(self.render_sync(&theme, cx))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            });
        for s in &skills {
            list = list.child(match &form {
                Some(form) if form.editing.as_deref() == Some(s.name.as_str()) => {
                    self.render_form(form, &theme, cx)
                }
                _ => self.render_skill(s, form.is_some(), &theme, cx),
            });
        }
        match &form {
            Some(form) if form.editing.is_none() => {
                list = list.child(self.render_form(form, &theme, cx))
            }
            Some(_) => {}
            None => {
                list = list.child(
                    h_flex().child(
                        crate::design::button("skill-add")
                            .icon(IconName::Plus)
                            .label("Add skill")
                            .small()
                            .secondary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    ),
                )
            }
        }
        self.form = form;
        list
    }
}
