//! "Clone from GitHub": pick one of your repositories (from every account
//! `gh` is signed in to) or paste a URL, choose a parent folder, and clone it
//! into a new project.

use std::{collections::HashSet, path::PathBuf, time::Duration};

use futures::{StreamExt as _, channel::mpsc};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, MoveDown, MoveUp},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    github::{self, Account, CloneOptions, CloneTarget, Reachability, Repo},
    runtime::{on_tokio, on_tokio_cancellable},
    store,
};

/// How many recent clones the list remembers.
const RECENT: usize = 5;

pub enum CloneDialogEvent {
    /// The repository is at `path` (freshly cloned, or already there).
    Done {
        name: String,
        path: PathBuf,
        parent: PathBuf,
    },
}

/// Remembered between dialogs, in `clone.json`.
#[derive(Default, Serialize, Deserialize)]
struct Prefs {
    /// Labels of the accounts that clone over ssh.
    #[serde(default)]
    ssh: Vec<String>,
    /// Lowercase `owner/repo` of recent clones, newest first.
    #[serde(default)]
    recent: Vec<String>,
    #[serde(default)]
    shallow: bool,
    /// The label of the account whose repositories are listed.
    #[serde(default)]
    filter: Option<String>,
}

impl Prefs {
    fn path() -> PathBuf {
        store::data_dir().join("clone.json")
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
            tracing::warn!("saving clone preferences: {err:#}");
        }
    }
}

/// Scores `text` when every character of `query` (lowercase) appears in it
/// in order; contiguous runs, segment starts and substrings score higher.
fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut score = if lower.contains(query) { 20 } else { 0 };
    let mut from = 0;
    let mut last: Option<usize> = None;
    for q in query.chars() {
        let i = from + chars[from..].iter().position(|&c| c == q)?;
        score += 1;
        if last.is_some_and(|l| l + 1 == i) {
            score += 5;
        }
        if i == 0 || matches!(chars[i - 1], '/' | '-' | '_' | '.' | ' ') {
            score += 8;
        }
        last = Some(i);
        from = i + 1;
    }
    Some(score)
}

/// `None` while loading.
type Loaded<T> = Option<Result<T, String>>;

/// A listed repository.
struct Entry<'a> {
    repo: &'a Repo,
    account: &'a Account,
    recent: bool,
}

pub struct CloneDialog {
    input: Entity<InputState>,
    /// The input's value as last handled.
    text: String,
    branch: Entity<InputState>,
    /// `None` while loading.
    accounts: Option<Result<Vec<Account>, String>>,
    /// Per account, in `accounts` order; `None` while loading.
    repos: Vec<(Account, Loaded<Vec<Repo>>)>,
    /// Which account's repositories to list; `None` lists them all.
    filter: Option<Account>,
    /// The account to clone as.
    account: Option<Account>,
    /// A typed target that isn't one of the listed repositories, and whether
    /// it can be reached (`None` while checking).
    check: Option<(String, Option<Reachability>)>,
    prefs: Prefs,
    options_open: bool,
    /// The list row picked with the arrow keys.
    highlighted: Option<usize>,
    scroll: ScrollHandle,
    /// The scroll container's child index of each row, as last rendered.
    row_children: Vec<usize>,
    /// Lowercase `owner/repo` of listed repositories already in place.
    cloned: HashSet<String>,
    parent: PathBuf,
    assistant: bool,
    /// The latest git progress line while cloning.
    cloning: Option<String>,
    /// Where the running clone writes, removed if it's cancelled.
    cloning_dest: Option<PathBuf>,
    clone_task: Option<Task<()>>,
    error: Option<String>,
    _check: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CloneDialogEvent> for CloneDialog {}

impl CloneDialog {
    pub fn new(parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo or URL"));
        let branch = cx.new(|cx| InputState::new(window, cx).placeholder("Default branch"));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    // Ignore the echo of `select_entry` setting the value.
                    let text = this.input.read(cx).value().to_string();
                    if text != this.text {
                        this.text = text;
                        this.input_changed(cx);
                    }
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(ix) = this.highlighted {
                        this.select_entry(ix, window, cx);
                    }
                    this.clone_repo(window, cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&branch, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.clone_repo(window, cx);
                }
            }),
        ];
        let load = cx.spawn(async move |this, cx| {
            let accounts = on_tokio(github::list_accounts()).await;
            this.update(cx, |this, cx| {
                if let Ok(accounts) = &accounts {
                    for account in accounts {
                        this.load_repos(account.clone(), cx);
                    }
                    this.filter = this
                        .prefs
                        .filter
                        .as_ref()
                        .and_then(|label| accounts.iter().find(|a| a.label() == *label))
                        .cloned();
                }
                this.accounts = Some(accounts.map_err(|e| format!("{e:#}")));
                // A target typed before the accounts arrived is checked again.
                this.input_changed(cx);
            })
            .ok();
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        Self {
            input,
            text: String::new(),
            branch,
            accounts: None,
            repos: Vec::new(),
            filter: None,
            account: None,
            check: None,
            prefs: Prefs::load(),
            options_open: false,
            highlighted: None,
            scroll: ScrollHandle::new(),
            row_children: Vec::new(),
            cloned: HashSet::new(),
            parent,
            assistant: false,
            cloning: None,
            cloning_dest: None,
            clone_task: None,
            error: None,
            _check: None,
            _tasks: vec![load],
            _subscriptions: subscriptions,
        }
    }

    pub fn for_assistant(parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut dialog = Self::new(parent, window, cx);
        dialog.assistant = true;
        dialog
    }

    fn load_repos(&mut self, account: Account, cx: &mut Context<Self>) {
        self.repos.push((account.clone(), None));
        let task = cx.spawn(async move |this, cx| {
            let key = account.clone();
            let repos = on_tokio(async move { github::list_repos(&account).await }).await;
            this.update(cx, |this, cx| {
                if let Some(entry) = this.repos.iter_mut().find(|(a, _)| *a == key) {
                    entry.1 = Some(repos.map_err(|e| format!("{e:#}")));
                }
                this.refresh_cloned();
                this.input_changed(cx);
            })
            .ok();
        });
        self._tasks.push(task);
    }

    fn uses_ssh(&self, account: Option<&Account>) -> bool {
        account.is_some_and(|a| self.prefs.ssh.contains(&a.label()))
    }

    /// Where `target` is cloned to.
    fn dest_for(&self, target: &CloneTarget) -> PathBuf {
        if self.assistant {
            // Include the remote URL in the folder key: owner/repo names can collide.
            use std::hash::{Hash as _, Hasher as _};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            target.url.hash(&mut hash);
            self.parent
                .join(format!("{}-{:016x}", target.name, hash.finish()))
        } else {
            self.parent.join(&target.name)
        }
    }

    fn refresh_cloned(&mut self) {
        let mut cloned = HashSet::new();
        for (account, repos) in &self.repos {
            let Some(Ok(repos)) = repos else { continue };
            let ssh = self.uses_ssh(Some(account));
            for repo in repos {
                if github::parse_clone_target(repo.url(ssh))
                    .is_some_and(|t| self.dest_for(&t).join(".git").exists())
                {
                    cloned.insert(repo.name_with_owner.to_lowercase());
                }
            }
        }
        self.cloned = cloned;
    }

    /// Listed repositories matching `query` (lowercase): recent clones
    /// first when it's empty, otherwise best matches first.
    fn entries(&self, query: &str) -> Vec<Entry<'_>> {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for (account, repos) in &self.repos {
            if self.filter.as_ref().is_some_and(|f| f != account) {
                continue;
            }
            let Some(Ok(repos)) = repos else { continue };
            for repo in repos {
                let lower = repo.name_with_owner.to_lowercase();
                let score = if query.is_empty() {
                    Some(0)
                } else {
                    fuzzy_score(query, &lower).or_else(|| {
                        repo.description
                            .as_deref()
                            .filter(|d| d.to_lowercase().contains(query))
                            .map(|_| 0)
                    })
                };
                let Some(score) = score else { continue };
                if !seen.insert(lower.clone()) {
                    continue;
                }
                let recent = query
                    .is_empty()
                    .then(|| self.prefs.recent.iter().position(|r| *r == lower))
                    .flatten();
                entries.push((
                    recent.unwrap_or(usize::MAX),
                    -score,
                    Entry {
                        repo,
                        account,
                        recent: recent.is_some(),
                    },
                ));
            }
        }
        entries.sort_by_key(|(recent, score, _)| (*recent, *score));
        entries.into_iter().map(|(_, _, e)| e).collect()
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_lowercase()
    }

    /// The listed repository named `name`, preferring the current account's.
    fn listed(&self, name: &str) -> Option<(&Repo, &Account)> {
        let find = |account: &Account| {
            self.repos.iter().find_map(|(a, repos)| match repos {
                Some(Ok(repos)) if a == account => repos
                    .iter()
                    .find(|r| r.name_with_owner.eq_ignore_ascii_case(name))
                    .map(|r| (r, a)),
                _ => None,
            })
        };
        self.account
            .iter()
            .chain(self.filter.iter())
            .chain(self.repos.iter().map(|(a, _)| a))
            .find_map(find)
    }

    /// What the Clone button clones: a listed repository over its account's
    /// protocol, or the typed target.
    fn target(&self, cx: &App) -> Option<CloneTarget> {
        let text = self.input.read(cx).value().trim().to_string();
        if let Some((repo, account)) = self.listed(&text)
            && let Some(target) = github::parse_clone_target(repo.url(self.uses_ssh(Some(account))))
        {
            return Some(target);
        }
        let target = github::parse_clone_target(&text)?;
        // The `owner/repo` shorthand follows the account's protocol too.
        let shorthand = !text.contains("://") && !text.starts_with("git@");
        if shorthand
            && self.uses_ssh(self.account.as_ref())
            && let Some(url) = github::ssh_url(&target.url)
        {
            return Some(CloneTarget {
                url,
                name: target.name,
            });
        }
        Some(target)
    }

    /// Picks the account for a listed repository, or checks that a typed
    /// target is reachable.
    fn input_changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.highlighted = None;
        let text = self.input.read(cx).value().trim().to_string();
        if let Some((_, account)) = self.listed(&text) {
            self.account = Some(account.clone());
            self.check = None;
            self._check = None;
        } else if let Some(target) = github::parse_clone_target(&text) {
            if self.check.as_ref().is_none_or(|(t, _)| *t != text) {
                self.account = None;
                self.check = Some((text.clone(), None));
                let accounts = match &self.accounts {
                    Some(Ok(accounts)) => accounts.clone(),
                    _ => Vec::new(),
                };
                self._check = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let check = async move {
                        let check = github::check_reachable(target.url, accounts);
                        Ok(tokio::time::timeout(Duration::from_secs(15), check)
                            .await
                            .unwrap_or_else(|_| {
                                Reachability::Error("Timed out checking the URL".into())
                            }))
                    };
                    let result = on_tokio_cancellable(check)
                        .await
                        .unwrap_or_else(|e| Reachability::Error(format!("{e:#}")));
                    this.update(cx, |this, cx| {
                        if this.check.as_ref().is_some_and(|(t, _)| *t == text) {
                            if let Reachability::Reachable { via: Some(a) } = &result {
                                this.account = Some(a.clone());
                            }
                            this.check = Some((text, Some(result)));
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
        } else {
            self.account = None;
            self.check = None;
            self._check = None;
        }
        cx.notify();
    }

    fn move_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.entries(&self.query(cx)).len();
        if len == 0 {
            return;
        }
        let next = match self.highlighted {
            None if delta > 0 => 0,
            None => len - 1,
            Some(ix) => (ix as isize + delta).rem_euclid(len as isize) as usize,
        };
        self.highlighted = Some(next);
        if let Some(&child) = self.row_children.get(next) {
            self.scroll.scroll_to_item(child);
        }
        cx.notify();
    }

    fn select_entry(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloning.is_some() {
            return;
        }
        let Some((name, account)) = self
            .entries(&self.query(cx))
            .get(ix)
            .map(|e| (e.repo.name_with_owner.clone(), e.account.clone()))
        else {
            return;
        };
        self.account = Some(account);
        self.check = None;
        self._check = None;
        self.text = name.clone();
        self.input.update(cx, |i, cx| i.set_value(name, window, cx));
        self.highlighted = None;
        self.error = None;
        cx.notify();
    }

    fn set_filter(&mut self, filter: Option<Account>, cx: &mut Context<Self>) {
        self.prefs.filter = filter.as_ref().map(Account::label);
        self.prefs.save();
        self.filter = filter;
        self.highlighted = None;
        if self.filter.is_some() && self.check.is_none() {
            // Clone a listed repository as the account it's shown under.
            let text = self.input.read(cx).value().trim().to_string();
            if let Some((_, a)) = self.listed(&text) {
                self.account = Some(a.clone());
            }
        }
        cx.notify();
    }

    fn set_ssh(&mut self, account: &Account, ssh: bool, cx: &mut Context<Self>) {
        let label = account.label();
        self.prefs.ssh.retain(|l| *l != label);
        if ssh {
            self.prefs.ssh.push(label);
        }
        self.prefs.save();
        self.refresh_cloned();
        cx.notify();
    }

    fn remember(&mut self, target: &CloneTarget) {
        let Some((_, path)) = github::repo_path(&target.url) else {
            return;
        };
        let path = path.to_lowercase();
        self.prefs.recent.retain(|r| *r != path);
        self.prefs.recent.insert(0, path);
        self.prefs.recent.truncate(RECENT);
        self.prefs.save();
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
                    this.refresh_cloned();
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
        let Some(target) = self.target(cx) else {
            self.error = Some("Enter owner/repo or a git URL.".into());
            cx.notify();
            return;
        };
        if let Some((_, Some(Reachability::NotFound))) = &self.check {
            self.error =
                Some("No signed-in account can see this repository. Check the URL.".into());
            cx.notify();
            return;
        }
        let parent = self.parent.clone();
        let dest = self.dest_for(&target);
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
            self.remember(&target);
            cx.emit(CloneDialogEvent::Done {
                name: target.name,
                path: dest,
                parent,
            });
            return;
        }
        self.error = None;
        self.cloning = Some(format!("Cloning {}…", target.url));
        self.cloning_dest = Some(dest.clone());
        let account = self.account.clone();
        let branch = self.branch.read(cx).value().trim().to_string();
        let options = CloneOptions {
            branch: (!branch.is_empty()).then_some(branch),
            shallow: self.prefs.shallow,
        };
        let (tx, mut rx) = mpsc::unbounded();
        let progress = cx.spawn(async move |this, cx| {
            while let Some(line) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    if this.clone_task.is_some() {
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
            let (to, url) = (dest.clone(), target.url.clone());
            let result =
                on_tokio_cancellable(
                    async move { github::clone(url, &to, account, options, tx).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.cloning = None;
                this.cloning_dest = None;
                this.clone_task = None;
                match result {
                    Ok(()) => {
                        this.remember(&target);
                        cx.emit(CloneDialogEvent::Done {
                            name: target.name,
                            path: dest,
                            parent,
                        })
                    }
                    Err(err) => this.error = Some(format!("Clone failed: {err:#}")),
                }
                cx.notify();
            })
            .ok();
        });
        self.clone_task = Some(clone);
        self._tasks.push(progress);
        cx.notify();
    }

    /// Stops the running clone (killing git) and removes what it wrote.
    fn cancel_clone(&mut self, cx: &mut Context<Self>) {
        if self.clone_task.take().is_none() {
            return;
        }
        self.cloning = Some("Cancelling…".into());
        let dest = self.cloning_dest.take();
        let cleanup = cx.spawn(async move |this, cx| {
            if let Some(dest) = dest {
                // Give the killed git a moment to let go of the folder.
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                cx.background_executor()
                    .spawn(async move {
                        let _ = std::fs::remove_dir_all(dest);
                    })
                    .await;
            }
            this.update(cx, |this, cx| {
                this.cloning = None;
                this.error = Some("Clone cancelled.".into());
                cx.notify();
            })
            .ok();
        });
        self._tasks.push(cleanup);
        cx.notify();
    }

    fn account_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Ok(accounts)) = &self.accounts else {
            return None;
        };
        if accounts.len() < 2 {
            return None;
        }
        let choices = std::iter::once(None).chain(accounts.iter().cloned().map(Some));
        let buttons = choices.enumerate().map(|(i, choice)| {
            let label = choice
                .as_ref()
                .map_or_else(|| "All accounts".to_string(), Account::label);
            let variant = if self.filter == choice {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Ghost
            };
            crate::design::compact_button(("clone-account", i))
                .label(label)
                .xsmall()
                .with_variant(variant)
                .on_click(cx.listener(move |this, _, _, cx| this.set_filter(choice.clone(), cx)))
        });
        Some(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(buttons)
                .into_any_element(),
        )
    }

    fn options_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let busy = self.cloning.is_some();
        let protocol = self.account.clone().map(|account| {
            let ssh = self.uses_ssh(Some(&account));
            let button =
                |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
                    let account = account.clone();
                    crate::design::compact_button(id)
                        .label(label)
                        .xsmall()
                        .with_variant(if on == ssh {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_ssh(&account, on, cx)))
                };
            h_flex()
                .gap_1()
                .child(div().text_color(theme.muted_foreground).child("Protocol"))
                .child(button("clone-https", "HTTPS", false, cx))
                .child(button("clone-ssh", "SSH", true, cx))
        });
        h_flex()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().text_color(theme.muted_foreground).child("Branch"))
                    .child(
                        div()
                            .w(crate::design::layout_px(150.))
                            .child(Input::new(&self.branch).small().disabled(busy)),
                    ),
            )
            .child(
                Checkbox::new("clone-shallow")
                    .label("Latest commit only")
                    .checked(self.prefs.shallow)
                    .disabled(busy)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.prefs.shallow = *checked;
                        this.prefs.save();
                        cx.notify();
                    })),
            )
            .children(protocol)
            .into_any_element()
    }

    fn check_row(&self, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let (text, result) = self.check.as_ref()?;
        let (icon, message, color): (Option<IconName>, String, Hsla) = match result {
            None => (None, format!("Checking {text}…"), theme.muted_foreground),
            Some(Reachability::Reachable { via: Some(a) }) => (
                Some(IconName::CircleCheck),
                format!("Reachable as {}", a.label()),
                theme.success,
            ),
            Some(Reachability::Reachable { via: None }) => (
                Some(IconName::CircleCheck),
                "Reachable".into(),
                theme.success,
            ),
            Some(Reachability::NotFound) => (
                Some(IconName::CircleX),
                "Not found, or no signed-in account has access".into(),
                theme.danger,
            ),
            Some(Reachability::Error(err)) => (Some(IconName::CircleX), err.clone(), theme.danger),
        };
        Some(
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .text_sm()
                .border_b_1()
                .border_color(theme.border)
                .text_color(color)
                .map(|d| match icon {
                    Some(icon) => d.child(Icon::new(icon).xsmall()),
                    None => d.child(Spinner::new().small()),
                })
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .overflow_hidden()
                        .child(message),
                )
                .into_any_element(),
        )
    }
}

impl Drop for CloneDialog {
    /// Closing the dialog mid-clone stops git; don't leave half a repository.
    fn drop(&mut self) {
        if let Some(dest) = self.cloning_dest.take()
            && self.clone_task.take().is_some()
        {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                let _ = std::fs::remove_dir_all(dest);
            });
        }
    }
}

fn pill(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .text_xs()
        .px_1()
        .flex_shrink_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .child(text.into())
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let busy = self.cloning.is_some();
        let query = self.query(cx);
        let show_owner = self.filter.is_none() && self.repos.len() > 1;
        let status = |text: String| {
            h_flex()
                .p_3()
                .gap_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let heading = |text: &'static str| {
            div()
                .px_3()
                .pt_2()
                .pb_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };

        let mut children: Vec<AnyElement> = Vec::new();
        let mut row_children = Vec::new();
        match &self.accounts {
            None => children.push(
                status("Loading your accounts…".into())
                    .child(Spinner::new().small())
                    .into_any_element(),
            ),
            Some(Err(err)) => children.push(status(err.clone()).into_any_element()),
            Some(Ok(_)) => {
                children.extend(self.check_row(cx));
                let entries = self.entries(&query);
                let any_recent = entries.first().is_some_and(|e| e.recent);
                for (ix, entry) in entries.iter().enumerate() {
                    if any_recent && ix == 0 {
                        children.push(heading("Recent").into_any_element());
                    } else if any_recent && !entry.recent && entries[ix - 1].recent {
                        children.push(heading("All repositories").into_any_element());
                    }
                    let repo = entry.repo;
                    let lower = repo.name_with_owner.to_lowercase();
                    let chosen = lower == query;
                    let highlighted = self.highlighted == Some(ix);
                    row_children.push(children.len());
                    children.push(
                        h_flex()
                            .id(("repo", ix))
                            .mx_1()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(chosen, |d| {
                                d.bg(theme.accent).text_color(theme.accent_foreground)
                            })
                            .when(!chosen && highlighted, |d| d.bg(theme.accent.opacity(0.5)))
                            .when(!chosen, |d| d.hover(|d| d.bg(theme.accent.opacity(0.5))))
                            .child(
                                Icon::new(IconName::Github)
                                    .xsmall()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .flex_shrink_0()
                                    .child(repo.name_with_owner.clone()),
                            )
                            .when(repo.is_private, |d| d.child(pill("Private", &theme)))
                            .when(self.cloned.contains(&lower), |d| {
                                d.child(pill("Cloned", &theme))
                            })
                            .when(show_owner, |d| d.child(pill(entry.account.label(), &theme)))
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
                            .when_some(repo.pushed_at, |d, at| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(crate::workspace::ago(at)),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_entry(ix, window, cx)
                            }))
                            .into_any_element(),
                    );
                }
                for (account, repos) in &self.repos {
                    if self.filter.as_ref().is_some_and(|f| f != account) {
                        continue;
                    }
                    match repos {
                        None => children.push(
                            status(format!("Loading {}…", account.label()))
                                .child(Spinner::new().small())
                                .into_any_element(),
                        ),
                        Some(Err(err)) => children
                            .push(status(format!("{}: {err}", account.label())).into_any_element()),
                        Some(Ok(_)) => {}
                    }
                }
                if entries.is_empty() && self.repos.iter().all(|(_, r)| r.is_some()) {
                    children.push(
                        status("No matching repositories. You can still clone any URL.".into())
                            .into_any_element(),
                    );
                }
            }
        }
        self.row_children = row_children;
        let exists = self
            .target(cx)
            .is_some_and(|t| self.dest_for(&t).join(".git").exists());

        v_flex()
            .gap_3()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_highlight(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_highlight(1, cx);
                cx.stop_propagation();
            }))
            .child(Input::new(&self.input).disabled(busy))
            .children(self.account_picker(cx))
            .child(
                v_flex()
                    .id("repo-list")
                    .h(crate::design::layout_px(240.))
                    .py_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .children(children),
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
                    .when_some(self.account.as_ref(), |d, a| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("as {}", a.label())),
                        )
                    })
                    .child(
                        crate::design::compact_button("clone-options")
                            .label("Options")
                            .xsmall()
                            .with_variant(if self.options_open {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Ghost
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.options_open = !this.options_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::design::compact_button("clone-parent")
                            .label("Change…")
                            .xsmall()
                            .secondary()
                            .disabled(busy || self.assistant)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_parent(window, cx)),
                            ),
                    ),
            )
            .when(self.options_open, |d| d.child(self.options_row(cx)))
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
                            .disabled(busy && self.clone_task.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.clone_task.is_some() {
                                    this.cancel_clone(cx);
                                } else {
                                    window.close_dialog(cx);
                                }
                            })),
                    )
                    .child(
                        crate::design::button("clone-go")
                            .label(if exists { "Open" } else { "Clone" })
                            .small()
                            .primary()
                            .disabled(
                                busy || matches!(
                                    self.check,
                                    Some((_, Some(Reachability::NotFound)))
                                ),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clone_repo(window, cx)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Account, CloneDialog, Prefs, Repo, fuzzy_score};
    use gpui_kit::{AppContext as _, TestAppContext};

    fn repo(name: &str) -> Repo {
        serde_json::from_value(serde_json::json!({
            "full_name": name,
            "clone_url": format!("https://github.com/{name}.git"),
            "ssh_url": format!("git@github.com:{name}.git"),
        }))
        .unwrap()
    }

    #[gpui_kit::test]
    fn arrow_keys_pick_and_enter_selects(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let parent =
            std::env::temp_dir().join(format!("wisp-clone-ui-{}", uuid::Uuid::new_v4().simple()));
        let mut dialog = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut d = CloneDialog::new(parent.clone(), window, cx);
                // Stop the real `gh` lookup and list fixed repositories.
                d._tasks.clear();
                let account = Account {
                    host: "github.com".into(),
                    login: "me".into(),
                    active: true,
                };
                d.accounts = Some(Ok(vec![account.clone()]));
                d.repos = vec![(
                    account,
                    Some(Ok(vec![
                        repo("me/alpha"),
                        repo("me/beta"),
                        repo("me/gamma"),
                    ])),
                )];
                d.prefs = Prefs::default();
                d
            });
            dialog = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let dialog = dialog.unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes("down down");
        assert_eq!(dialog.read_with(cx, |d, _| d.highlighted), Some(1));
        cx.simulate_keystrokes("up up");
        assert_eq!(dialog.read_with(cx, |d, _| d.highlighted), Some(2));
        // Typing narrows the list; Enter picks the highlighted match. Its
        // folder exists without Git, so it stops there instead of cloning.
        std::fs::create_dir_all(parent.join("gamma")).unwrap();
        cx.simulate_input("ga");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        dialog.read_with(cx, |d, cx| {
            assert_eq!(d.input.read(cx).value(), "me/gamma");
            assert!(d.error.as_deref().unwrap().contains("not a Git repository"));
            assert!(d.cloning.is_none());
        });
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn fuzzy_matches_in_order() {
        assert!(fuzzy_score("zp", "uxsoft/zedpilot").is_some());
        assert!(fuzzy_score("pz", "uxsoft/zedpilot").is_none());
        // Substrings and segment starts beat scattered letters.
        assert!(fuzzy_score("pilot", "uxsoft/zedpilot") > fuzzy_score("pilot", "a/p-xixlxoxt"));
        assert!(fuzzy_score("zed", "uxsoft/zedpilot") > fuzzy_score("zed", "a/fizzled"));
    }
}
