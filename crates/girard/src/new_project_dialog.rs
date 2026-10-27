//! "New Project": describe an idea, name the project, and Girard makes its
//! folder and first commit, creates its GitHub repository (unless it's to
//! live only on this computer) and hands the idea to the project's
//! Orchestrator.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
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

/// The dialog's width, before the UI scale.
pub const WIDTH: f32 = 620.;

pub struct NewProjectDialog {
    idea: Entity<TextareaState>,
    name: Entity<InputState>,
    /// The name as Girard last suggested it; typing anything else stops the
    /// suggestions.
    suggested: String,
    name_edited: bool,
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
        let description = short_description(&idea);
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
        let readme = github::readme(&name, "", &idea);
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

    /// A ghost chip choosing who owns the repository.
    fn owner_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let owners = match &self.owners {
            None => {
                return h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new().xsmall())
                    .child("Loading your accounts…")
                    .into_any_element();
            }
            Some(Err(err)) => {
                return div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element();
            }
            Some(Ok(owners)) => owners.clone(),
        };
        let chosen = self.owner.clone();
        let weak = cx.entity().downgrade();
        chip("new-project-owner", Lucide::Github)
            .label(
                chosen
                    .as_ref()
                    .map_or_else(|| "Choose an owner".into(), |o| o.login().to_string()),
            )
            .tooltip("Who owns the GitHub repository")
            .disabled(self.creating.is_some())
            .dropdown_menu(move |mut menu, _, _| {
                for owner in &owners {
                    let weak = weak.clone();
                    let pick = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(owner.label())
                            .checked(chosen.as_ref() == Some(owner))
                            .on_click(move |_, _, cx| {
                                weak.update(cx, |this, cx| {
                                    this.set_github(true, cx);
                                    this.set_owner(pick.clone(), cx);
                                })
                                .ok();
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn visibility_chip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let public = self.prefs.public;
        let weak = cx.entity().downgrade();
        chip(
            "new-project-visibility",
            if public { Lucide::Globe } else { Lucide::Lock },
        )
        .label(if public { "Public" } else { "Private" })
        .disabled(self.creating.is_some())
        .dropdown_menu(move |menu, _, _| {
            let (private, publ) = (weak.clone(), weak.clone());
            menu.item(
                PopupMenuItem::new("Private · you and the people you invite")
                    .checked(!public)
                    .on_click(move |_, _, cx| {
                        private.update(cx, |t, cx| t.set_public(false, cx)).ok();
                    }),
            )
            .item(
                PopupMenuItem::new("Public · anyone can see it")
                    .checked(public)
                    .on_click(move |_, _, cx| {
                        publ.update(cx, |t, cx| t.set_public(true, cx)).ok();
                    }),
            )
        })
    }

    /// What's wrong with the name as typed, before anything is created.
    fn name_problem(&self, cx: &App) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            None
        } else if !github::valid_repo_name(&name) {
            Some("Use letters, digits, “.”, “-” or “_”, without spaces.".into())
        } else if self.parent.join(&name).exists() {
            Some(format!(
                "{} already exists.",
                crate::workspace::display_path(&self.parent.join(&name))
            ))
        } else {
            None
        }
    }
}

/// A quiet chip for the GitHub card's choices.
fn chip(id: &'static str, icon: Lucide) -> Button {
    crate::design::compact_button(id)
        .icon(Icon::new(icon))
        .xsmall()
        .ghost()
        .dropdown_caret(true)
}

/// A card choosing where the project lives.
fn place_card(
    id: &'static str,
    icon: Lucide,
    title: &'static str,
    note: &'static str,
    chosen: bool,
    accent: Hsla,
    theme: &Theme,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if chosen { accent } else { theme.border })
        .when(chosen, |d| d.bg(theme.sidebar_accent))
        .when(!chosen, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
        })
        .child(
            h_flex()
                .gap_2()
                .child(Icon::new(icon).small())
                .child(div().text_sm().font_medium().child(title)),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(note),
        )
}

/// The idea's first sentence, as the GitHub repository's description.
fn short_description(idea: &str) -> String {
    const LIMIT: usize = 350;
    let line = idea.trim().lines().next().unwrap_or_default().trim();
    let sentence = line
        .find(". ")
        .map_or(line, |end| &line[..=end])
        .trim_end_matches(':');
    if sentence.len() <= LIMIT {
        return sentence.to_string();
    }
    let mut end = LIMIT - 1;
    while !sentence.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &sentence[..end])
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
        let accent = crate::design::brand(cx).accent;
        let busy = self.creating.is_some();
        let github = self.prefs.github;
        let parent = format!(
            "{}{}",
            crate::workspace::display_path(&self.parent),
            std::path::MAIN_SEPARATOR
        );
        let problem = self.name_problem(cx);

        v_flex()
            .gap_3()
            // Cmd+Enter (Ctrl+Enter elsewhere) creates from anywhere in the form.
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.secondary() {
                    cx.stop_propagation();
                    this.create(window, cx);
                }
            }))
            .child(Textarea::new(&self.idea).w_full().disabled(busy))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_sm().font_medium().child("Name"))
                    // The name inside its path; the path picks the folder.
                    .child(
                        Input::new(&self.name).disabled(busy).prefix(
                            crate::design::compact_button("new-project-parent")
                                .label(parent)
                                .xsmall()
                                .ghost()
                                .disabled(busy)
                                .tooltip("Choose the folder it's made in")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.choose_parent(window, cx)
                                })),
                        ),
                    )
                    .when_some(problem, |d, problem| {
                        d.child(div().text_xs().text_color(theme.danger).child(problem))
                    }),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .gap_2()
                    .child(
                        place_card(
                            "new-project-github",
                            Lucide::Github,
                            "On GitHub",
                            "Tickets can start right away",
                            github,
                            accent,
                            &theme,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| this.set_github(true, cx)))
                        })
                        .when(github, |d| {
                            d.child(
                                h_flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .pt_1()
                                    .child(self.owner_chip(cx))
                                    .child(self.visibility_chip(cx)),
                            )
                        }),
                    )
                    .child(
                        place_card(
                            "new-project-local",
                            Lucide::Laptop,
                            "Only this computer",
                            "Tickets merge locally; add a remote any time",
                            !github,
                            accent,
                            &theme,
                        )
                        .when(!busy, |d| {
                            d.on_click(cx.listener(|this, _, _, cx| this.set_github(false, cx)))
                        }),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(h_flex().flex_1().min_w_0().gap_2().text_xs().map(|d| {
                        match (&self.creating, &self.error) {
                            (Some(line), _) => d
                                .text_color(theme.muted_foreground)
                                .child(Spinner::new().small())
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .overflow_hidden()
                                        .child(line.clone()),
                                ),
                            (None, Some(error)) => d.text_color(theme.danger).child(error.clone()),
                            (None, None) if !self.can_start => d
                                .text_color(theme.danger)
                                .child("Connect a provider in Settings first."),
                            (None, None) => d,
                        }
                    }))
                    .child(
                        crate::design::button("new-project-cancel")
                            .label("Cancel")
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
                            .label("Create project")
                            .primary()
                            .tooltip(if cfg!(target_os = "macos") {
                                "⌘Enter"
                            } else {
                                "Ctrl+Enter"
                            })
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
                    window.open_movable_dialog(cx, "New Project", move |dialog, _, _| {
                        dialog.w(crate::design::layout_px(super::WIDTH)).child(view.clone())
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
    fn the_idea_s_first_sentence_describes_the_repository() {
        use super::short_description;
        assert_eq!(
            short_description("A meal planner. Weekly plans and recipes.\nMore."),
            "A meal planner."
        );
        assert_eq!(
            short_description("  A meal planner for families: plans\n\nand lists"),
            "A meal planner for families: plans"
        );
        assert_eq!(short_description("Habits:"), "Habits");
        let long = "é".repeat(400);
        let short = short_description(&long);
        assert!(short.len() <= 350 + "…".len() && short.ends_with('…'));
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
