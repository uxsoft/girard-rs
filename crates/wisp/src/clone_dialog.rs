//! "Clone from GitHub": pick one of your repositories (via `gh`) or paste a
//! URL, choose a parent folder, and clone it into a new project.

use std::path::PathBuf;

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{Input, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    github::{self, Repo},
    runtime::on_tokio,
};

pub enum CloneDialogEvent {
    /// The repository is at `path` (freshly cloned, or already there).
    Done {
        name: String,
        path: PathBuf,
        parent: PathBuf,
    },
}

pub struct CloneDialog {
    input: Entity<InputState>,
    /// `None` while loading.
    repos: Option<Result<Vec<Repo>, String>>,
    parent: PathBuf,
    agent: bool,
    /// The latest git progress line while cloning.
    cloning: Option<String>,
    error: Option<String>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CloneDialogEvent> for CloneDialog {}

impl CloneDialog {
    pub fn new(parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo or URL"));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.clone_repo(window, cx),
                _ => {}
            });
        let load = cx.spawn(async move |this, cx| {
            let repos = on_tokio(github::list_repos()).await;
            this.update(cx, |this, cx| {
                this.repos = Some(repos.map_err(|e| format!("{e:#}")));
                cx.notify();
            })
            .ok();
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        Self {
            input,
            repos: None,
            parent,
            agent: false,
            cloning: None,
            error: None,
            _tasks: vec![load],
            _subscriptions: vec![subscription],
        }
    }

    pub fn for_agent(parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut dialog = Self::new(parent, window, cx);
        dialog.agent = true;
        dialog
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Clone here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(dir) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.parent = dir;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn clone_repo(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.cloning.is_some() {
            return;
        }
        let text = self.input.read(cx).value();
        let Some(target) = github::parse_clone_target(&text) else {
            self.error = Some("Enter owner/repo or a git URL.".into());
            cx.notify();
            return;
        };
        let parent = self.parent.clone();
        let dest = if self.agent {
            // Include the remote URL in the folder key: owner/repo names can collide.
            use std::hash::{Hash as _, Hasher as _};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            target.url.hash(&mut hash);
            parent.join(format!("{}-{:016x}", target.name, hash.finish()))
        } else {
            parent.join(&target.name)
        };
        if dest.exists() {
            if !dest.join(".git").exists() {
                self.error = Some(
                    "The destination exists but is not a Git repository. Choose another folder."
                        .into(),
                );
                cx.notify();
                return;
            }
            // Already cloned: use it as is.
            cx.emit(CloneDialogEvent::Done {
                name: target.name,
                path: dest,
                parent,
            });
            return;
        }
        self.error = None;
        self.cloning = Some(format!("Cloning {}…", target.url));
        let (tx, mut rx) = mpsc::unbounded();
        let progress = cx.spawn(async move |this, cx| {
            while let Some(line) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    if this.cloning.is_some() {
                        this.cloning = Some(line);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        let clone = cx.spawn(async move |this, cx| {
            let to = dest.clone();
            let result = on_tokio(async move { github::clone(target.url, &to, tx).await }).await;
            this.update(cx, |this, cx| {
                this.cloning = None;
                match result {
                    Ok(()) => cx.emit(CloneDialogEvent::Done {
                        name: target.name,
                        path: dest,
                        parent,
                    }),
                    Err(err) => this.error = Some(format!("Clone failed: {err:#}")),
                }
                cx.notify();
            })
            .ok();
        });
        self._tasks.extend([progress, clone]);
        cx.notify();
    }
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let busy = self.cloning.is_some();
        let query = self.input.read(cx).value().to_lowercase();
        let repos: AnyElement = match &self.repos {
            None => h_flex()
                .p_3()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child("Loading your repositories…")
                .into_any_element(),
            Some(Err(err)) => div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(err.clone())
                .into_any_element(),
            Some(Ok(repos)) => {
                let rows: Vec<AnyElement> = repos
                    .iter()
                    .filter(|r| {
                        query.is_empty()
                            || r.name_with_owner.to_lowercase().contains(&query)
                            || r.description
                                .as_deref()
                                .is_some_and(|d| d.to_lowercase().contains(&query))
                    })
                    .enumerate()
                    .map(|(i, repo)| {
                        let chosen = repo.name_with_owner.to_lowercase() == query;
                        let name = repo.name_with_owner.clone();
                        h_flex()
                            .id(("repo", i))
                            .w_full()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(chosen, |d| {
                                d.bg(theme.accent).text_color(theme.accent_foreground)
                            })
                            .when(!chosen, |d| d.hover(|d| d.bg(theme.accent.opacity(0.5))))
                            .child(
                                Icon::new(IconName::Github)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(div().text_sm().flex_shrink_0().child(name.clone()))
                            .when(repo.is_private, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .px_1()
                                        .rounded(theme.radius)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_color(theme.muted_foreground)
                                        .child("Private"),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .child(repo.description.clone().unwrap_or_default()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.cloning.is_none() {
                                    this.input
                                        .update(cx, |i, cx| i.set_value(name.clone(), window, cx));
                                    this.error = None;
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    })
                    .collect();
                if rows.is_empty() {
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No matching repositories. You can still clone any URL.")
                        .into_any_element()
                } else {
                    v_flex().p_1().children(rows).into_any_element()
                }
            }
        };

        v_flex()
            .gap_3()
            .child(Input::new(&self.input).disabled(busy))
            .child(
                div()
                    .id("repo-list")
                    .h(crate::design::layout_px(240.))
                    .overflow_y_scroll()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(repos),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child("Clone into"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(self.parent.display().to_string()),
                    )
                    .child(
                        crate::design::compact_button("clone-parent")
                            .label("Change…")
                            .xsmall()
                            .secondary()
                            .disabled(busy || self.agent)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_parent(window, cx)),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_xs().text_color(theme.danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .when_some(self.cloning.clone(), |d, line| {
                                d.child(Spinner::new().small()).child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .child(line),
                                )
                            }),
                    )
                    .child(
                        crate::design::button("clone-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .disabled(busy)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        crate::design::button("clone-go")
                            .label("Clone")
                            .small()
                            .primary()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clone_repo(window, cx)),
                            ),
                    ),
            )
    }
}
