//! The "Sandboxes" settings tab: the container images agents can run their
//! sessions in, each a Dockerfile and a runtime, with a form to add or edit
//! one and its image build's status, log and controls.

use std::path::PathBuf;

use gpui_kit::component::{
    ActiveTheme as _, IconName, Side, Sizable as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

mod build;

pub(crate) use build::status_text;

use crate::{
    agents::{self, AgentHub},
    code_editor::{self, CodeEditor, CodeEditorEvent},
    containers::{self, ContainerRuntime, MountKind, SandboxMounts, images},
    sandboxes::{self, Sandbox, SandboxConfig, SandboxHub},
};

/// Adding or editing a sandbox.
struct SandboxForm {
    /// The sandbox being edited; `None` when adding one.
    editing: Option<String>,
    name: Entity<InputState>,
    runtime: ContainerRuntime,
    mounts: SandboxMounts,
    dockerfile: Entity<CodeEditor>,
    /// The image build's log is open.
    show_log: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

pub struct SandboxSettings {
    hub: Entity<SandboxHub>,
    agents: Entity<AgentHub>,
    form: Option<SandboxForm>,
    /// The sandbox whose Delete button was pressed once and awaits
    /// confirmation.
    confirm_delete: Option<String>,
    error: Option<String>,
    /// Podman, which sandboxes need, and whether it runs MicroVMs.
    podman: Option<PathBuf>,
    krun: bool,
    _subscriptions: Vec<Subscription>,
}

impl SandboxSettings {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let hub = sandboxes::hub(cx);
        // Sandbox folders may have been edited since the hub last looked.
        hub.update(cx, |hub, cx| hub.reload(cx));
        let agents = agents::hub(cx);
        let images = images::hub(cx);
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&agents, |_, _, cx| cx.notify()),
            cx.observe(&images, |_, _, cx| cx.notify()),
        ];
        Self {
            hub,
            agents,
            form: None,
            confirm_delete: None,
            error: None,
            podman: containers::podman_path(),
            krun: containers::krun_available(),
            _subscriptions: subscriptions,
        }
    }

    fn open_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let existing = id
            .as_deref()
            .and_then(|id| self.hub.read(cx).get(id))
            .cloned();
        let config = existing.as_ref().and_then(|s| s.config.clone().ok());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Node and Rust")
                .default_value(config.as_ref().map(|c| c.name.clone()).unwrap_or_default())
        });
        let dockerfile_text = existing
            .as_ref()
            .and_then(|s| s.dockerfile.clone())
            .unwrap_or_else(containers::templates::default_dockerfile);
        let dockerfile = cx.new(|cx| {
            CodeEditor::new(
                dockerfile_text,
                code_editor::Options::language(code_editor::DOCKERFILE).lines(16),
                window,
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&name, |this, _, e: &InputEvent, cx| {
                if let InputEvent::Change = e
                    && let Some(form) = &mut this.form
                    && form.error.take().is_some()
                {
                    cx.notify();
                }
            }),
            cx.subscribe(&dockerfile, |this, _, e: &CodeEditorEvent, cx| match e {
                CodeEditorEvent::Changed => {
                    if let Some(form) = &mut this.form {
                        form.error = None;
                    }
                    cx.notify();
                }
                CodeEditorEvent::Save => this.save(cx),
            }),
        ];
        self.form = Some(SandboxForm {
            editing: existing.map(|s| s.id),
            name,
            runtime: config.as_ref().map(|c| c.runtime).unwrap_or_default(),
            mounts: config.map(|c| c.mounts).unwrap_or_default(),
            dockerfile,
            show_log: false,
            error: None,
            _subscriptions: subscriptions,
        });
        self.confirm_delete = None;
        cx.notify();
    }

    fn update_form(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut SandboxForm)) {
        if let Some(form) = &mut self.form {
            f(form);
            form.error = None;
            cx.notify();
        }
    }

    fn reset_dockerfile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let template = containers::templates::default_dockerfile();
        form.dockerfile
            .update(cx, |editor, cx| editor.replace_text(template, window, cx));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let config = SandboxConfig {
            name: form.name.read(cx).value().to_string(),
            runtime: form.runtime,
            mounts: form.mounts,
        };
        let runtime = form.runtime;
        let dockerfile = form.dockerfile.read(cx).text(cx);
        let editing = form.editing.clone();
        let result = sandboxes::change(cx, || match &editing {
            Some(id) => sandboxes::update(id, config, &dockerfile).map(|()| id.clone()),
            None => sandboxes::create(config, &dockerfile),
        });
        match result {
            Ok(id) => {
                self.form = None;
                // Built ahead, so its agents' first sessions start at once.
                if self.podman.is_some() {
                    images::hub(cx).update(cx, |hub, cx| {
                        if matches!(
                            hub.status(&id, &dockerfile),
                            images::ImageStatus::NotBuilt
                                | images::ImageStatus::Unknown
                                | images::ImageStatus::Failed(_)
                                | images::ImageStatus::Cancelled
                        ) {
                            hub.build(&id, &dockerfile, runtime, false, cx);
                        }
                    });
                }
            }
            Err(err) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        let result = sandboxes::change(cx, || sandboxes::delete(id));
        if result.is_ok() {
            images::hub(cx).update(cx, |hub, cx| hub.remove_sandbox(id, cx));
        }
        self.error = result.err().map(|e| format!("{e:#}"));
        cx.notify();
    }

    fn render_sandbox(
        &self,
        sandbox: &Sandbox,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = sandbox.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("sandbox-{suffix}-{id}"));
        let (edit, delete) = (id.clone(), id.clone());
        let confirming = self.confirm_delete.as_deref() == Some(id.as_str());
        let users = sandboxes::users(&id, self.agents.read(cx).agents());
        let used_by = match users.len() {
            0 => "No agent runs in it".to_string(),
            _ => format!("Used by {}", users.join(", ")),
        };
        let details = match &sandbox.config {
            Ok(config) => v_flex()
                .gap_0p5()
                .children(self.render_card_status(sandbox, config.runtime, busy, theme, cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(config.mounts.summary()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(used_by),
                ),
            Err(err) => v_flex().child(div().text_xs().text_color(theme.danger).child(err.clone())),
        };
        h_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .font_semibold()
                            .text_sm()
                            .child(sandbox.name().to_string()),
                    )
                    .child(details),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_shrink_0()
                    .when(sandbox.config.is_ok(), |d| {
                        d.child(
                            crate::design::compact_button(btn("edit"))
                                .label("Edit")
                                .xsmall()
                                .ghost()
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_form(Some(edit.clone()), window, cx)
                                })),
                        )
                    })
                    .child(
                        crate::design::compact_button(btn("remove"))
                            .map(|b| {
                                if confirming {
                                    b.label("Confirm delete").danger()
                                } else {
                                    b.icon(IconName::Delete).ghost().tooltip("Delete sandbox")
                                }
                            })
                            .xsmall()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.confirm_delete.as_deref() == Some(delete.as_str()) {
                                    this.delete(&delete, cx);
                                } else {
                                    this.confirm_delete = Some(delete.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_form(&self, form: &SandboxForm, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .w(crate::design::layout_px(88.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let note = |text: &'static str| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let runtime = form.runtime;
        let krun = self.krun;
        let weak = cx.entity().downgrade();
        let runtime_button = crate::design::button("sandbox-runtime")
            .secondary()
            .small()
            .label(runtime.label())
            .dropdown_caret(true)
            .tooltip("What isolates the sandbox's containers")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.check_side(Side::Right);
                for (choice, label) in [
                    (ContainerRuntime::Container, "Container (fastest start)"),
                    (
                        ContainerRuntime::MicroVm,
                        if krun {
                            "MicroVM (own kernel, krun)"
                        } else {
                            "MicroVM (install crun-krun)"
                        },
                    ),
                ] {
                    let weak = weak.clone();
                    let usable = choice == ContainerRuntime::Container || krun;
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(runtime == choice)
                            .disabled(!usable)
                            .on_click(move |_, _, cx| {
                                weak.update(cx, |this, cx| {
                                    this.update_form(cx, |form| form.runtime = choice)
                                })
                                .ok();
                            }),
                    );
                }
                menu
            });
        v_flex()
            .gap_3()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.ring)
            .child(
                div()
                    .font_semibold()
                    .text_sm()
                    .child(if form.editing.is_some() {
                        "Edit sandbox"
                    } else {
                        "Add sandbox"
                    }),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Name"))
                    .child(Input::new(&form.name).small().h(px(crate::design::CONTROL))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Runtime"))
                    .child(runtime_button),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_1()
                    .child(label("Mounts"))
                    .child(self.render_mounts(form, theme, cx)),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_1()
                    .child(label("Network"))
                    .child(div().flex_1().min_w_0().text_sm().child(
                        "Host network: reaches the internet and every service on this \
                         computer, including Girard's tools and model proxy.",
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex().justify_between().child(label("Dockerfile")).child(
                            crate::design::compact_button("sandbox-dockerfile-reset")
                                .label("Reset to template")
                                .xsmall()
                                .ghost()
                                .tooltip("Replace it with Girard's Dockerfile, which installs every harness's CLI")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reset_dockerfile(window, cx)
                                })),
                        ),
                    )
                    .child(note(
                        "The image must install the CLIs of the agents that use it (claude, \
                         codex or copilot). Each session runs a container of its own from it, \
                         with the mounts and network above.",
                    ))
                    .child(form.dockerfile.clone()),
            )
            .child(match &form.editing {
                Some(id) => self.render_build(id, form, theme, cx),
                None => note(
                    "Adding the sandbox builds its image, so its agents' first sessions start \
                     right away.",
                )
                .into_any_element(),
            })
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        crate::design::button("sandbox-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::button("sandbox-save")
                            .label(if form.editing.is_some() {
                                "Save"
                            } else {
                                "Add sandbox"
                            })
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
            .into_any_element()
    }

    /// The form's mount list: each mount with its switch, access, host path
    /// and what switching it off costs.
    fn render_mounts(
        &self,
        form: &SandboxForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = v_flex().flex_1().min_w_0().gap_2();
        for kind in MountKind::ALL {
            let on = form.mounts.enabled(kind);
            let note = if kind.required() {
                Some(("Required".to_string(), theme.muted_foreground))
            } else if !on {
                Some((format!("Off: {}.", kind.off_note()), theme.warning))
            } else {
                None
            };
            let id = format!("sandbox-mount-{kind:?}").to_lowercase();
            rows = rows.child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        crate::design::switch(SharedString::from(id))
                            .checked(on)
                            .small()
                            .disabled(kind.required())
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.update_form(cx, |form| form.mounts.set(kind, *checked))
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().text_sm().child(kind.label()))
                                    .child(
                                        div().text_xs().text_color(theme.muted_foreground).child(
                                            if kind.read_only() {
                                                "read-only"
                                            } else {
                                                "read-write"
                                            },
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(mount_source(kind)),
                            )
                            .when_some(note, |d, (text, color)| {
                                d.child(div().text_xs().text_color(color).child(text))
                            }),
                    ),
            );
        }
        rows.into_any_element()
    }

    /// Why sandboxes can't run, with what to do about it.
    fn render_podman(&self, theme: &Theme) -> Option<AnyElement> {
        let note = |text: &'static str| div().text_xs().text_color(theme.danger).child(text);
        if let Some(reason) = containers::unsupported_reason() {
            return Some(note(reason).into_any_element());
        }
        if self.podman.is_some() {
            return None;
        }
        Some(
            h_flex()
                .gap_2()
                .child(note("Install podman to run agents in sandboxes."))
                .child(
                    crate::design::compact_button("sandbox-podman-docs")
                        .label("podman.io")
                        .xsmall()
                        .ghost()
                        .on_click(|_, _, _| {
                            crate::launch::open_url("https://podman.io/docs/installation")
                        }),
                )
                .into_any_element(),
        )
    }
}

/// Where mount `kind` comes from on this computer.
fn mount_source(kind: MountKind) -> String {
    use crate::workspace::display_path;
    let home = dirs::home_dir().unwrap_or_default();
    match kind {
        MountKind::Session => "Each session's folder".into(),
        MountKind::Git => "The main checkout's .git, for ticket worktrees".into(),
        MountKind::Runtime => display_path(&crate::store::runtime_dir()),
        MountKind::Images => display_path(&crate::store::images_dir()),
        MountKind::GitConfig => containers::git_config_paths(&home)
            .iter()
            .map(|p| display_path(p))
            .collect::<Vec<_>>()
            .join(" · "),
        MountKind::Harness => agent_core::HarnessKind::ALL
            .iter()
            .map(|h| {
                let (dir, _) =
                    containers::harness_config_dir(*h, &home, |name| std::env::var(name).ok());
                display_path(&dir)
            })
            .collect::<Vec<_>>()
            .join(" · "),
        MountKind::GhAuth => format!(
            "The accounts gh is signed in to here, copied to {} in memory when the container starts",
            containers::GH_CONFIG_DIR
        ),
        MountKind::Home => format!(
            "Volume {} at {}, one per agent",
            containers::home_volume("<agent>"),
            display_path(&home)
        ),
    }
}

impl Render for SandboxSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sandboxes = self.hub.read(cx).sandboxes().to_vec();
        let form = self.form.take();
        let mut list = v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "Container images agents can run in, instead of directly on this \
                         computer. Agents share a sandbox's image; each session gets a \
                         container of its own. Pick one in an agent's form. Kept in {}.",
                        sandboxes::dir().display()
                    )),
            )
            .children(self.render_podman(&theme))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            });
        for sandbox in &sandboxes {
            list = list.child(match &form {
                Some(form) if form.editing.as_deref() == Some(sandbox.id.as_str()) => {
                    self.render_form(form, &theme, cx)
                }
                _ => self.render_sandbox(sandbox, form.is_some(), &theme, cx),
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
                        crate::design::button("sandbox-add")
                            .icon(IconName::Plus)
                            .label("Add sandbox")
                            .small()
                            .secondary()
                            .disabled(containers::unsupported_reason().is_some())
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
