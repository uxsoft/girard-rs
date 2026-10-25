//! "New Project from Idea": describe an idea, name the project, and Girard
//! makes its folder and first commit, creates its GitHub repository (unless
//! that's switched off) and hands the idea to the project's Orchestrator.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    github::{self, Account},
    runtime::{on_tokio, on_tokio_cancellable},
    store,
};

/// A project the dialog created.
pub struct NewProject {
    pub name: String,
    pub path: PathBuf,
    pub parent: PathBuf,
    pub idea: String,
    /// The GitHub `owner/name`, when it was created there.
    pub remote: Option<String>,
    /// What went wrong after the repository was created.
    pub warning: Option<String>,
}

pub enum NewProjectEvent {
    Done(NewProject),
}

/// Remembered between dialogs, in `new_project.json`.
#[derive(Serialize, Deserialize)]
struct Prefs {
    #[serde(default = "yes")]
    github: bool,
    #[serde(default)]
    public: bool,
    /// [`Owner::key`] of the owner last created under.
    #[serde(default)]
    owner: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            github: true,
            public: false,
            owner: None,
        }
    }
}

impl Prefs {
    fn path() -> PathBuf {
        store::data_dir().join("new_project.json")
    }

    fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let result = serde_json::to_vec_pretty(self)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| store::write_atomic(&Self::path(), &bytes));
        if let Err(err) = result {
            tracing::warn!("saving new project preferences: {err:#}");
        }
    }
}

/// Who a new repository belongs to: a signed-in account, or one of its
/// organizations created as that account.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    account: Account,
    org: Option<String>,
}

impl Owner {
    fn label(&self) -> String {
        match &self.org {
            Some(org) => format!("{org} (as {})", self.account.label()),
            None => self.account.label(),
        }
    }

    fn login(&self) -> &str {
        self.org.as_deref().unwrap_or(&self.account.login)
    }

    fn key(&self) -> String {
        match &self.org {
            Some(org) => format!("{}/{org}", self.account.label()),
            None => self.account.label(),
        }
    }
}

pub struct NewProjectDialog {
    idea: Entity<TextareaState>,
    name: Entity<InputState>,
    /// The name as Girard last suggested it; typing anything else stops the
    /// suggestions.
    suggested: String,
    name_edited: bool,
    description: Entity<InputState>,
    /// `None` while loading the accounts; organizations follow them in.
    owners: Option<Result<Vec<Owner>, String>>,
    owner: Option<Owner>,
    prefs: Prefs,
    parent: PathBuf,
    /// Whether a provider is connected, so the Orchestrator can take the idea.
    can_start: bool,
    /// The step running while creating.
    creating: Option<String>,
    /// Where the running creation writes, removed if it fails or is cancelled
    /// before its GitHub repository exists.
    creating_dest: Option<PathBuf>,
    /// Set once the GitHub repository exists.
    published: Arc<AtomicBool>,
    create_task: Option<Task<()>>,
    error: Option<String>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NewProjectEvent> for NewProjectDialog {}

impl NewProjectDialog {
    pub fn new(
        parent: PathBuf,
        can_start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let idea = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(5, 12)
                .placeholder("What do you want to build?")
        });
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("my-project"));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
        let subscriptions = vec![
            cx.subscribe_in(&idea, window, |this, _, event, window, cx| {
                if let InputEvent::Change = event {
                    this.idea_changed(window, cx);
                }
            }),
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    // Ignore the echo of a suggestion being filled in.
                    let text = this.name.read(cx).value().to_string();
                    if text != this.suggested {
                        this.name_edited = !text.trim().is_empty();
                    }
                    this.error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.create(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&description, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.create(window, cx);
                }
            }),
        ];
        let prefs = Prefs::load();
        let load = cx.spawn(async move |this, cx| {
            let accounts = on_tokio(github::list_accounts()).await;
            this.update(cx, |this, cx| {
                if let Ok(accounts) = &accounts {
                    for account in accounts {
                        this.load_orgs(account.clone(), cx);
                    }
                }
                this.owners = Some(
                    accounts
                        .map(|accounts| {
                            accounts
                                .into_iter()
                                .map(|account| Owner { account, org: None })
                                .collect()
                        })
                        .map_err(|e| format!("{e:#}")),
                );
                this.pick_remembered_owner();
                cx.notify();
            })
            .ok();
        });
        idea.update(cx, |i, cx| i.focus(window, cx));
        Self {
            idea,
            name,
            suggested: String::new(),
            name_edited: false,
            description,
            owners: None,
            owner: None,
            prefs,
            parent,
            can_start,
            creating: None,
            creating_dest: None,
            published: Arc::new(AtomicBool::new(false)),
            create_task: None,
            error: None,
            _tasks: vec![load],
            _subscriptions: subscriptions,
        }
    }

    /// Adds `account`'s organizations after it; a failed lookup only logs.
    fn load_orgs(&mut self, account: Account, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let key = account.clone();
            let orgs = on_tokio(async move { github::list_orgs(&account).await }).await;
            let orgs = match orgs {
                Ok(orgs) => orgs,
                Err(err) => {
                    tracing::warn!("listing {}'s organizations: {err:#}", key.label());
                    return;
                }
            };
            this.update(cx, |this, cx| {
                if let Some(Ok(owners)) = &mut this.owners {
                    let at = owners
                        .iter()
                        .rposition(|o| o.account == key)
                        .map_or(owners.len(), |i| i + 1);
                    let orgs = orgs.into_iter().map(|org| Owner {
                        account: key.clone(),
                        org: Some(org),
                    });
                    owners.splice(at..at, orgs);
                }
                this.pick_remembered_owner();
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(task);
    }

    /// The remembered owner once it's listed, else the first account.
    fn pick_remembered_owner(&mut self) {
        let Some(Ok(owners)) = &self.owners else {
            return;
        };
        let remembered = self
            .prefs
            .owner
            .as_ref()
            .and_then(|key| owners.iter().find(|o| o.key() == *key));
        match remembered {
            Some(owner) => self.owner = Some(owner.clone()),
            None if self.owner.is_none() => self.owner = owners.first().cloned(),
            None => {}
        }
    }

    fn idea_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if !self.name_edited {
            let suggestion = github::suggest_repo_name(self.idea.read(cx).value().as_ref());
            if suggestion != self.suggested {
                self.suggested = suggestion.clone();
                self.name
                    .update(cx, |i, cx| i.set_value(suggestion, window, cx));
            }
        }
        cx.notify();
    }

    fn set_owner(&mut self, owner: Owner, cx: &mut Context<Self>) {
        self.prefs.owner = Some(owner.key());
        self.prefs.save();
        self.owner = Some(owner);
        cx.notify();
    }

    fn set_github(&mut self, github: bool, cx: &mut Context<Self>) {
        self.prefs.github = github;
        self.prefs.save();
        self.error = None;
        cx.notify();
    }

    fn set_public(&mut self, public: bool, cx: &mut Context<Self>) {
        self.prefs.public = public;
        self.prefs.save();
        cx.notify();
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Create here".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(dir) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.parent = dir;
                    this.error = None;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn fail(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    fn create(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.creating.is_some() || !self.can_start {
            return;
        }
        let idea = self.idea.read(cx).value().trim().to_string();
        let name = self.name.read(cx).value().trim().to_string();
        let description = self.description.read(cx).value().trim().to_string();
        if idea.is_empty() {
            return self.fail("Describe your idea first.", cx);
        }
        if !github::valid_repo_name(&name) {
            return self.fail(
                "Name the project with letters, digits, “.”, “-” or “_”, without spaces.",
                cx,
            );
        }
        let owner = if self.prefs.github {
            match (&self.owners, &self.owner) {
                (_, Some(owner)) => Some(owner.clone()),
                (Some(Err(err)), _) => return self.fail(err.clone(), cx),
                _ => return self.fail("Wait for your GitHub accounts to load.", cx),
            }
        } else {
            None
        };
        let parent = self.parent.clone();
        let dest = parent.join(&name);
        if dest.exists() {
            return self.fail(
                format!(
                    "{} already exists. Choose another name or folder.",
                    dest.display()
                ),
                cx,
            );
        }
        self.error = None;
        self.creating = Some("Creating local repository…".into());
        self.creating_dest = Some(dest.clone());
        self.published = Arc::new(AtomicBool::new(false));
        let published = self.published.clone();
        let private = !self.prefs.public;
        let (tx, mut rx) = mpsc::unbounded::<String>();
        let progress = cx.spawn(async move |this, cx| {
            while let Some(line) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    if this.create_task.is_some() {
                        this.creating = Some(line);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        let readme = github::readme(&name, &description, &idea);
        let (to, repo_name) = (dest.clone(), name.clone());
        let work = async move {
            let dir = to.clone();
            tokio::task::spawn_blocking(move || {
                github::init_repo(&dir)?;
                github::initial_commit(&dir, &readme)
            })
            .await??;
            let Some(owner) = owner else {
                return anyhow::Ok((None, None));
            };
            let _ = tx.unbounded_send(format!("Creating {}/{repo_name} on GitHub…", owner.login()));
            let auth = github::account_auth(&owner.account).await?;
            let repo = github::create_repo(
                &auth,
                owner.org.as_deref(),
                &repo_name,
                &description,
                private,
            )
            .await?;
            published.store(true, Ordering::SeqCst);
            let _ = tx.unbounded_send("Pushing…".into());
            let full_name = repo.name_with_owner.clone();
            let account = owner.account.clone();
            let pushed = tokio::task::spawn_blocking(move || github::publish(&to, &repo, &account))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            let warning = pushed.err().map(|err| {
                format!(
                    "Created {full_name} on GitHub, but pushing the first commit failed: {err:#}"
                )
            });
            Ok((Some(full_name), warning))
        };
        let task = cx.spawn(async move |this, cx| {
            let result = on_tokio_cancellable(work).await;
            this.update(cx, |this, cx| {
                this.creating = None;
                this.creating_dest = None;
                this.create_task = None;
                match result {
                    Ok((remote, warning)) => cx.emit(NewProjectEvent::Done(NewProject {
                        name,
                        path: dest,
                        parent,
                        idea,
                        remote,
                        warning,
                    })),
                    Err(err) => {
                        if !this.published.load(Ordering::SeqCst) {
                            remove_later(dest, Duration::ZERO);
                        }
                        this.error = Some(format!("Could not create the project: {err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.create_task = Some(task);
        self._tasks.push(progress);
        cx.notify();
    }

    /// Stops the running creation and removes its folder, unless its GitHub
    /// repository already exists.
    fn cancel_create(&mut self, cx: &mut Context<Self>) {
        if self.create_task.take().is_none() {
            return;
        }
        self.creating = None;
        if let Some(dest) = self.creating_dest.take() {
            if self.published.load(Ordering::SeqCst) {
                self.error = Some(format!(
                    "Cancelled. The GitHub repository was already created; the project is kept at {}.",
                    dest.display()
                ));
            } else {
                remove_later(dest, Duration::from_millis(300));
                self.error = Some("Cancelled.".into());
            }
        }
        cx.notify();
    }

    fn owner_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.creating.is_some();
        let row = h_flex().gap_1().flex_wrap().text_sm().child(
            div()
                .w(px(80.))
                .text_color(theme.muted_foreground)
                .child("Owner"),
        );
        match &self.owners {
            None => row
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Loading your accounts…"),
                )
                .into_any_element(),
            Some(Err(err)) => row
                .child(div().text_xs().text_color(theme.danger).child(err.clone()))
                .into_any_element(),
            Some(Ok(owners)) => row
                .children(owners.iter().enumerate().map(|(i, owner)| {
                    let chosen = self.owner.as_ref() == Some(owner);
                    let owner = owner.clone();
                    crate::design::compact_button(("new-project-owner", i))
                        .label(owner.label())
                        .xsmall()
                        .with_variant(if chosen {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .disabled(busy)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.set_owner(owner.clone(), cx)),
                        )
                }))
                .into_any_element(),
        }
    }

    fn visibility_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.creating.is_some();
        let public = self.prefs.public;
        let button = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            crate::design::compact_button(id)
                .label(label)
                .xsmall()
                .with_variant(if on == public {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.set_public(on, cx)))
        };
        h_flex()
            .gap_1()
            .text_sm()
            .child(
                div()
                    .w(px(80.))
                    .text_color(theme.muted_foreground)
                    .child("Visibility"),
            )
            .child(button("new-project-private", "Private", false, cx))
            .child(button("new-project-public", "Public", true, cx))
            .into_any_element()
    }
}

/// Removes `dir` in the background after `delay`, giving killed processes a
/// moment to let go of it.
fn remove_later(dir: PathBuf, delay: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = std::fs::remove_dir_all(dir);
    });
}

impl Drop for NewProjectDialog {
    /// Closing the dialog mid-way stops the work; don't leave half a project.
    fn drop(&mut self) {
        if let Some(dest) = self.creating_dest.take()
            && self.create_task.take().is_some()
            && !self.published.load(Ordering::SeqCst)
        {
            remove_later(dest, Duration::from_millis(300));
        }
    }
}

impl Render for NewProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let busy = self.creating.is_some();
        let field_label = |text: &'static str| div().text_sm().font_medium().child(text);
        let github = self.prefs.github;

        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Idea"))
                    .child(Textarea::new(&self.idea).w_full().disabled(busy)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(field_label("Name"))
                            .child(Input::new(&self.name).disabled(busy)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(field_label("Description"))
                            .child(Input::new(&self.description).disabled(busy)),
                    ),
            )
            .child(
                Checkbox::new("new-project-github")
                    .label("Create on GitHub")
                    .checked(github)
                    .disabled(busy)
                    .on_click(
                        cx.listener(|this, checked: &bool, _, cx| this.set_github(*checked, cx)),
                    ),
            )
            .when(github, |d| {
                d.child(self.owner_row(cx)).child(self.visibility_row(cx))
            })
            .when(!github, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Tickets can start once the project has a remote."),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(theme.muted_foreground).child("Create in"))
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
                        crate::design::compact_button("new-project-parent")
                            .label("Change…")
                            .xsmall()
                            .secondary()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_parent(window, cx)),
                            ),
                    ),
            )
            .when(!self.can_start, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child("Connect a provider in Settings first."),
                )
            })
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
                            .when_some(self.creating.clone(), |d, line| {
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
                        crate::design::button("new-project-cancel")
                            .label("Cancel")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.create_task.is_some() {
                                    this.cancel_create(cx);
                                } else {
                                    window.close_dialog(cx);
                                }
                            })),
                    )
                    .child(
                        crate::design::button("new-project-create")
                            .label("Create")
                            .small()
                            .primary()
                            .disabled(busy || !self.can_start)
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, NewProjectDialog, Owner, Prefs};
    use gpui_kit::{AppContext as _, TestAppContext};

    #[gpui_kit::test]
    fn suggests_names_and_checks_before_creating(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().to_path_buf();
        let account = Account {
            host: "github.com".into(),
            login: "me".into(),
            active: true,
        };
        let mut dialog = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut d = NewProjectDialog::new(parent.clone(), true, window, cx);
                // Stop the real `gh` lookup and list fixed owners.
                d._tasks.clear();
                d.prefs = Prefs::default();
                d.owners = Some(Ok(vec![
                    Owner {
                        account: account.clone(),
                        org: None,
                    },
                    Owner {
                        account: account.clone(),
                        org: Some("acme".into()),
                    },
                ]));
                d.pick_remembered_owner();
                d
            });
            dialog = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let dialog = dialog.unwrap();
        cx.run_until_parked();
        let name = |cx: &mut gpui_kit::VisualTestContext| {
            dialog.read_with(cx, |d, cx| d.name.read(cx).value().to_string())
        };

        // The idea is focused; its first words name the project.
        cx.simulate_input("Meal planner for families");
        cx.run_until_parked();
        assert_eq!(name(cx), "meal-planner-for-families");
        assert_eq!(
            dialog.read_with(cx, |d, _| d.owner.as_ref().map(Owner::label)),
            Some("me".into())
        );
        assert_eq!(
            dialog.read_with(cx, |d, _| d.owners.as_ref().unwrap().as_ref().unwrap()[1]
                .label()),
            "acme (as me)"
        );

        // A name the user typed stays as the idea changes.
        dialog.update_in(cx, |d, window, cx| {
            d.name.update(cx, |i, cx| {
                i.set_value("", window, cx);
                i.focus(window, cx);
            })
        });
        cx.simulate_input("chores");
        cx.run_until_parked();
        dialog.update_in(cx, |d, window, cx| {
            d.idea.update(cx, |i, cx| i.focus(window, cx))
        });
        cx.simulate_input(" and roommates");
        cx.run_until_parked();
        assert_eq!(name(cx), "chores");

        // An existing folder stops the creation before anything is written.
        std::fs::create_dir(parent.join("chores")).unwrap();
        dialog.update_in(cx, |d, window, cx| d.create(window, cx));
        dialog.read_with(cx, |d, _| {
            assert!(d.error.as_deref().unwrap().contains("already exists"));
            assert!(d.creating.is_none());
        });

        // So does a name GitHub would reject.
        dialog.update_in(cx, |d, window, cx| {
            d.name
                .update(cx, |i, cx| i.set_value("two words", window, cx));
            d.create(window, cx);
        });
        dialog.read_with(cx, |d, _| {
            assert!(d.error.as_deref().unwrap().contains("without spaces"));
        });

        // Without GitHub, no owner is needed.
        dialog.update_in(cx, |d, _, cx| {
            d.owner = None;
            d.set_github(false, cx);
        });
        assert!(dialog.read_with(cx, |d, _| !d.prefs.github && d.error.is_none()));
    }

    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/new-project-ui-test"]
    fn new_project_ui_preview() {
        use crate::{assets::Assets, movable_dialog::MovableDialogExt as _, store};
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{HeadlessAppContext, ParentElement as _, px, size};
        use std::sync::Arc;

        struct Host;
        impl gpui_kit::Render for Host {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                gpui_kit::div()
            }
        }

        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/new-project-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let account = Account {
            host: "github.com".into(),
            login: "uxsoft".into(),
            active: true,
        };
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            for github in [true, false] {
                let mut cx = HeadlessAppContext::with_platform(
                    Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                    Arc::new(Assets),
                    gpui_kit::platform::current_headless_renderer,
                );
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    crate::design::init(cx);
                    Theme::change(mode, None, cx);
                });
                let handle = cx
                    .open_window(size(px(900.), px(720.)), |window, cx| {
                        let host = cx.new(|_| Host);
                        cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
                    })
                    .unwrap();
                let parent = temp.path().join("Repos");
                let account = account.clone();
                cx.update_window(handle.into(), |_, window, cx| {
                    let view = cx.new(|cx| {
                        let mut d = NewProjectDialog::new(parent, true, window, cx);
                        d._tasks.clear();
                        d.prefs = Prefs::default();
                        d.prefs.github = github;
                        d.owners = Some(Ok(vec![
                            Owner {
                                account: account.clone(),
                                org: None,
                            },
                            Owner {
                                account,
                                org: Some("acme-labs".into()),
                            },
                        ]));
                        d.pick_remembered_owner();
                        d
                    });
                    view.update(cx, |d, cx| {
                        d.idea.update(cx, |i, cx| {
                            i.set_value(
                                "A meal planner for families: weekly plans, a shared shopping list and recipes everyone can add to.",
                                window,
                                cx,
                            )
                        });
                        d.idea_changed(window, cx);
                    });
                    window.open_movable_dialog(cx, "New Project from Idea", move |dialog, _, _| {
                        dialog.w(crate::design::layout_px(600.)).child(view.clone())
                    });
                })
                .unwrap();
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                let variant = if github { "github" } else { "local" };
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("new-project-{variant}-{appearance}.png")))
                    .unwrap();
            }
        }
    }

    #[test]
    fn prefs_default_to_private_github_repositories() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.github && !prefs.public && prefs.owner.is_none());
        let owner = Owner {
            account: Account {
                host: "ghe.corp.com".into(),
                login: "me".into(),
                active: false,
            },
            org: Some("team".into()),
        };
        assert_eq!(owner.key(), "me@ghe.corp.com/team");
        assert_eq!(owner.login(), "team");
    }
}
