//! A project's settings in one dialog: its icon and folder, the repository
//! settings and issue sync the board's popovers also hold (the rows are
//! shared), and a summary of its worktree setup.

use crate::design::px;
use std::{cell::RefCell, time::Duration};

use crate::github::Reachability;

use super::kanban_ui::SyncPresentation;
use super::*;
use crate::icon_picker::{IconPicker, IconTarget};

pub(super) use crate::git::RepoBranches;

/// The dialog's width; a smaller window narrows it.
const WIDTH: f32 = 560.;

/// What the dialog shows of a project, read from the workspace as it renders.
pub(super) struct ProjectSettingsModel {
    pub name: String,
    pub path: PathBuf,
    pub icon: Option<PathBuf>,
    /// The repository rows, without the branches the dialog lists itself.
    pub repository: RepositoryRows,
    pub sync: SyncPresentation,
    pub worktree: store::WorktreeConfig,
    /// The rules saved by "This project" on permission cards.
    pub allowed_tools: std::collections::BTreeSet<String>,
    /// How many rules apply in every project.
    pub global_allowed: usize,
}

/// Where saving a typed remote URL is.
#[derive(Clone, PartialEq, Eq)]
enum UrlStatus {
    Checking,
    Failed(String),
}

pub(super) struct ProjectSettings {
    workspace: WeakEntity<Workspace>,
    project: String,
    branches: Rc<RefCell<Option<RepoBranches>>>,
    /// The remote's URL, edited in place.
    url: Entity<InputState>,
    /// The remote [`Self::url`] was read from, and its URL; empty without one.
    loaded: (String, String),
    url_status: Option<UrlStatus>,
    /// How many patterns the repository's `.worktreeinclude` has, read once.
    include_patterns: usize,
    /// Opens from the project's icon, to choose another.
    icon_picker: Entity<IconPicker>,
    _url_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ProjectSettings {
    fn new(
        workspace: &Entity<Workspace>,
        project: String,
        (path, remote): (PathBuf, String),
        (name, icon, hub): (String, Option<PathBuf>, Entity<ProviderHub>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let icon_picker = {
            let target = IconTarget::Project {
                name,
                folder: path.clone(),
            };
            let (workspace, id) = (workspace.downgrade(), project.clone());
            let on_pick: crate::icon_picker::OnPick = Rc::new(move |change, window, cx| {
                workspace
                    .update(cx, |w, cx| w.set_project_icon(&id, change, window, cx))
                    .ok();
            });
            cx.new(|cx| IconPicker::new(target, icon, hub, on_pick, window, cx))
        };
        let branches = Rc::default();
        let include_patterns = crate::kanban::hooks::include_patterns(&path).len();
        load_repository_branches(path.clone(), Rc::clone(&branches), cx.weak_entity(), cx);
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo or clone URL"));
        let subscriptions = vec![
            cx.observe_in(workspace, window, |this, _, window, cx| {
                this.load_url(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&url, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_url(window, cx),
                InputEvent::Change | InputEvent::Focus => {}
            }),
        ];
        let mut this = Self {
            workspace: workspace.downgrade(),
            project,
            branches,
            url,
            loaded: Default::default(),
            url_status: None,
            include_patterns,
            icon_picker,
            _url_task: None,
            _subscriptions: subscriptions,
        };
        // The workspace is being updated: it can't be read yet.
        this.read_url(path, remote, window, cx);
        this
    }

    /// The project's folder, its remote and whether its settings can't change
    /// now; `None` once it's removed.
    fn repository(&self, cx: &App) -> Option<(PathBuf, String, bool)> {
        let workspace = self.workspace.upgrade()?;
        let workspace = workspace.read(cx);
        let project = workspace.project(&self.project)?;
        Some((
            project.path.clone(),
            project.remote.clone(),
            workspace.settings_blocked(&self.project),
        ))
    }

    /// Reads the URL of the remote picked since into the input.
    fn load_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, remote, _)) = self.repository(cx) else {
            return;
        };
        // A URL being saved selects its remote itself.
        if remote != self.loaded.0 && self.url_status != Some(UrlStatus::Checking) {
            self.read_url(path, remote, window, cx);
        }
    }

    /// Reads `remote`'s URL into the input, unless another is being typed.
    fn read_url(
        &mut self,
        path: PathBuf,
        remote: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loaded.0 = remote.clone();
        self._url_task = None;
        self.url_status = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            let reading = remote.clone();
            let url = cx
                .background_executor()
                .spawn(async move {
                    if reading.is_empty() {
                        return String::new();
                    }
                    crate::git::remote_url(&path, &reading).unwrap_or_default()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.loaded.0 == remote {
                    this.show_url(url, window, cx);
                }
            })
            .ok();
        });
        self._url_task = Some(task);
    }

    /// Shows `url` as the remote's, unless another is being typed.
    fn show_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.url.read(cx).value().trim().to_string();
        if typed.is_empty() || typed == self.loaded.1 {
            self.url
                .update(cx, |i, cx| i.set_value(url.clone(), window, cx));
        }
        self.loaded.1 = url;
        cx.notify();
    }

    /// Points the remote at the typed URL once it's found reachable, adding
    /// `origin` to a project without one.
    fn commit_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.url.read(cx).value().trim().to_string();
        if text.is_empty() || text == self.loaded.1 || self.url_status == Some(UrlStatus::Checking)
        {
            return;
        }
        let Some((path, remote, blocked)) = self.repository(cx) else {
            return;
        };
        if blocked {
            return;
        }
        let Some(target) = crate::github::parse_clone_target(&text) else {
            self.url_status = Some(UrlStatus::Failed("Enter owner/repo or a git URL.".into()));
            cx.notify();
            return;
        };
        // The `owner/repo` shorthand keeps the remote's protocol.
        let shorthand = !text.contains("://") && !text.starts_with("git@");
        let ssh = self.loaded.1.starts_with("git@") || self.loaded.1.starts_with("ssh://");
        let url = match crate::github::ssh_url(&target.url) {
            Some(ssh_url) if shorthand && ssh => ssh_url,
            _ => target.url,
        };
        if url == self.loaded.1 {
            self.url.update(cx, |i, cx| i.set_value(url, window, cx));
            return;
        }
        let repo_changed = !same_repository(&self.loaded.1, &url);
        let name = if remote.is_empty() {
            "origin".to_string()
        } else {
            remote
        };
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        // Merges wait until the remote and what follows from it agree.
        let held = workspace.update(cx, |w, cx| {
            w.workflow.remote_changes.insert(project.clone());
            cx.notify();
        });
        if held.is_err() {
            return;
        }
        self.url_status = Some(UrlStatus::Checking);
        cx.notify();
        // Detached: closing the dialog must not leave the change half done.
        cx.spawn_in(window, async move |this, cx| {
            let checking = url.clone();
            let check = async move {
                let accounts = crate::github::list_accounts().await.unwrap_or_default();
                let check = crate::github::check_reachable(checking, accounts);
                Ok(tokio::time::timeout(Duration::from_secs(15), check)
                    .await
                    .unwrap_or_else(|_| Reachability::Error("Timed out checking the URL".into())))
            };
            let reached = crate::runtime::on_tokio_cancellable(check)
                .await
                .unwrap_or_else(|e| Reachability::Error(format!("{e:#}")));
            // Whether git's remote has the URL now, though fetching may have failed.
            let (saved, changed) = match reached {
                // Closed before anything changed.
                _ if this.upgrade().is_none() => (Ok(()), false),
                Reachability::Reachable { via } => {
                    let (url, name) = (url.clone(), name.clone());
                    cx.background_executor()
                        .spawn(async move {
                            if let Some(account) = &via
                                && let Err(error) = crate::github::pin_account(&path, account)
                            {
                                return (Err(error), false);
                            }
                            let saved = crate::git::set_remote_url(&path, &name, &url);
                            let changed = saved.is_ok()
                                || crate::git::remote_url(&path, &name).is_ok_and(|now| now == url);
                            (saved, changed)
                        })
                        .await
                }
                Reachability::NotFound => (
                    Err(anyhow::anyhow!(
                        "Can't find this repository, or no signed-in account can see it."
                    )),
                    false,
                ),
                Reachability::Error(error) => (Err(anyhow::anyhow!(error)), false),
            };
            workspace
                .update_in(cx, |w, window, cx| {
                    w.workflow.remote_changes.remove(&project);
                    if changed {
                        w.remote_url_changed(&project, &name, repo_changed, window, cx);
                    }
                    // A merge may have waited for this.
                    w.schedule_autopilot(&project, window, cx);
                    cx.notify();
                })
                .ok();
            this.update_in(cx, |this, window, cx| {
                match saved {
                    Ok(()) => {
                        this.url_status = None;
                        this.loaded = (name, url.clone());
                        this.url.update(cx, |i, cx| i.set_value(url, window, cx));
                        if let Some((path, ..)) = this.repository(cx) {
                            let branches = Rc::clone(&this.branches);
                            load_repository_branches(path, branches, cx.weak_entity(), cx);
                        }
                    }
                    Err(error) => {
                        if changed {
                            this.loaded.0 = name;
                        }
                        this.url_status = Some(UrlStatus::Failed(format!("{error:#}")));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Calls `f` on the workspace with the project's id.
    fn act(
        &self,
        f: impl Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        move |_, window, cx| {
            workspace
                .update(cx, |w, cx| f(w, project.clone(), window, cx))
                .ok();
        }
    }

    fn render_general(&self, model: &ProjectSettingsModel, theme: &Theme) -> AnyElement {
        let path = model.path.clone();
        let folder = h_flex()
            .gap_2()
            .child(
                div()
                    .id("project-folder-path")
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .truncate()
                    .child(display_path(&model.path))
                    .tooltip({
                        let full = model.path.display().to_string();
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(full.clone())
                                .build(window, cx)
                        }
                    }),
            )
            .child(
                crate::design::compact_button("project-folder-change")
                    .label("Change…")
                    .xsmall()
                    .outline()
                    .on_click(self.act(Workspace::choose_project_folder)),
            )
            .child(
                crate::design::compact_button("project-folder-reveal")
                    .icon(IconName::FolderOpen)
                    .xsmall()
                    .ghost()
                    .tooltip(crate::launch::REVEAL_LABEL)
                    .on_click(move |_, _, _| crate::launch::reveal(&path)),
            );
        v_flex()
            .gap_3()
            .child(labelled("Folder", folder, theme))
            .into_any_element()
    }

    /// The remote's URL, and how saving it went.
    fn render_github(&self, locked: bool, theme: &Theme) -> AnyElement {
        let checking = self.url_status == Some(UrlStatus::Checking);
        let status = self.url_status.as_ref().map(|status| {
            let (text, color) = match status {
                UrlStatus::Checking => ("Checking…".to_string(), theme.muted_foreground),
                UrlStatus::Failed(error) => (error.clone(), theme.danger),
            };
            div().text_xs().text_color(color).child(text)
        });
        v_flex()
            .gap_1()
            .child(labelled(
                "GitHub",
                Input::new(&self.url).small().disabled(locked || checking),
                theme,
            ))
            .when_some(status, |d, status| d.child(labelled("", status, theme)))
            .into_any_element()
    }

    /// What runs without asking in this project's sessions, each with a
    /// remove button.
    fn render_allowed(&self, model: &ProjectSettingsModel, theme: &Theme) -> AnyElement {
        let (workspace, project) = (self.workspace.clone(), self.project.clone());
        let list = crate::allowed_rules::render(
            "project-allowed-remove",
            &model.allowed_tools,
            "Nothing yet. \u{201c}This project\u{201d} on a permission card adds a rule here.",
            theme,
            move |key, window, cx| {
                workspace
                    .update(cx, |w, cx| {
                        w.remove_allowed(Some(&project), &key, window, cx)
                    })
                    .ok();
            },
        );
        let mut body = v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("These run without asking in every session of this project."),
            )
            .child(list);
        if model.global_allowed > 0 {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} also in every project, in Settings \u{203a} Permissions.",
                        crate::text::count(model.global_allowed, "rule applies", "rules apply")
                    )),
            );
        }
        body.into_any_element()
    }

    fn render_worktree(&self, worktree: &store::WorktreeConfig, theme: &Theme) -> AnyElement {
        let mut parts = Vec::new();
        if !worktree.copy.is_empty() {
            let copy = worktree.copy.len();
            parts.push(crate::text::count(copy, "copy pattern", "copy patterns"));
        }
        if self.include_patterns > 0 {
            parts.push(crate::text::count(
                self.include_patterns,
                ".worktreeinclude pattern",
                ".worktreeinclude patterns",
            ));
        }
        if !worktree.setup.is_empty() {
            parts.push("setup script".into());
        }
        if !worktree.teardown.is_empty() {
            parts.push("teardown script".into());
        }
        if worktree.repo_scripts {
            parts.push("repository scripts".into());
        }
        let summary = if parts.is_empty() {
            "Not set up".to_string()
        } else {
            let mut summary = parts.join(" · ");
            summary[..1].make_ascii_uppercase();
            summary
        };
        labelled(
            "Hooks",
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(summary),
                )
                .child(
                    crate::design::compact_button("project-worktree-edit")
                        .label("Edit…")
                        .xsmall()
                        .outline()
                        .on_click(
                            self.act(|w, id, window, cx| w.open_worktree_setup(&id, window, cx)),
                        ),
                ),
            theme,
        )
        .into_any_element()
    }
}

impl Render for ProjectSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let model = self.workspace.upgrade().and_then(|workspace| {
            workspace.update(cx, |w, cx| w.project_settings_model(&self.project, cx))
        });
        let Some(model) = model else {
            return div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("This project was removed.")
                .into_any_element();
        };
        // The project may be renamed, or its icon changed elsewhere, meanwhile.
        let target = IconTarget::Project {
            name: model.name.clone(),
            folder: model.path.clone(),
        };
        let current = model.icon.clone();
        self.icon_picker.update(cx, |picker, cx| {
            picker.set_target(target, cx);
            picker.set_current(current, cx);
        });
        let section = |title: &'static str, body: AnyElement| {
            v_flex()
                .gap_3()
                .pt_4()
                .border_t_1()
                .border_color(theme.border)
                .child(div().text_sm().font_semibold().child(title))
                .child(body)
        };
        // The folder is in General, under it.
        let header = h_flex()
            .gap_3()
            .pb_1()
            .child(crate::icon_picker::icon_trigger(
                "project-icon",
                project_icon(model.icon.clone(), px(40.), &theme),
                40.,
                self.icon_picker.clone(),
                cx,
            ))
            .child(
                div()
                    .min_w_0()
                    .text_lg()
                    .font_semibold()
                    .truncate()
                    .child(model.name.clone()),
            );
        let locked = model.repository.blocked.is_some();
        let branches = self.branches.borrow().clone();
        let repository = repository_rows(
            RepositoryRows {
                branches,
                ..model.repository.clone()
            },
            cx,
        );
        let sync = sync_rows(
            self.workspace.clone(),
            self.project.clone(),
            model.sync.clone(),
            cx,
        );
        v_flex()
            // Fills the dialog by flexing (see `fit_child`).
            .w_full()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(header)
            .child(
                div()
                    .id("project-settings-content")
                    // As tall as this when the window has room; a dialog
                    // filling the window squeezes it (see `movable_dialog`).
                    .h(crate::design::layout_px(520.))
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .pr_1()
                    .child(
                        v_flex()
                            .gap_4()
                            .child(section("General", self.render_general(&model, &theme)))
                            .child(section(
                                "Repository",
                                v_flex()
                                    .gap_3()
                                    .child(self.render_github(locked, &theme))
                                    .child(repository)
                                    .into_any_element(),
                            ))
                            .child(section("Sync", sync))
                            .child(section(
                                "Worktree setup",
                                self.render_worktree(&model.worktree, &theme),
                            ))
                            .child(section(
                                "Allowed tools",
                                self.render_allowed(&model, &theme),
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Changes save automatically."),
            )
            .into_any_element()
    }
}

/// A project's icon at `size`, or a folder when it has none.
pub(super) fn project_icon(icon: Option<PathBuf>, size: Pixels, theme: &Theme) -> AnyElement {
    match icon {
        Some(icon) => img(icon)
            .size(size)
            .flex_shrink_0()
            .rounded(theme.radius)
            .into_any_element(),
        None => div()
            .size(size)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .bg(theme.muted)
            .child(
                Icon::new(IconName::FolderClosed)
                    .size(size * 0.5)
                    .text_color(theme.muted_foreground),
            )
            .into_any_element(),
    }
}

impl Workspace {
    /// Opens `project_id`'s settings.
    pub(super) fn open_project_settings(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repository) = self
            .project(&project_id)
            .map(|p| (p.path.clone(), p.remote.clone()))
        else {
            return;
        };
        self.refresh_repository(&project_id, cx);
        let workspace = cx.entity();
        let icon = (
            self.project(&project_id)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            self.project_icon(&project_id),
            self.hub.clone(),
        );
        let view =
            cx.new(|cx| ProjectSettings::new(&workspace, project_id, repository, icon, window, cx));
        window.open_movable_dialog(cx, "Project settings", move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(WIDTH))
                .fit_child(view.clone())
        });
    }
}

/// Lists `path`'s remote and local branches into `branches` in the
/// background, then redraws `view`.
pub(super) fn load_repository_branches<T: 'static>(
    path: PathBuf,
    branches: Rc<RefCell<Option<RepoBranches>>>,
    view: WeakEntity<T>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let found = cx
            .background_executor()
            .spawn(async move { crate::git::repository_branches(&path) })
            .await;
        match found {
            Ok(found) => *branches.borrow_mut() = Some(found),
            Err(error) => tracing::warn!("listing branches: {error:#}"),
        }
        view.update(cx, |_, cx| cx.notify()).ok();
    })
    .detach();
}

/// What the repository rows show and change.
#[derive(Clone)]
pub(super) struct RepositoryRows {
    pub workspace: WeakEntity<Workspace>,
    pub project: String,
    pub remote: String,
    pub target: Option<String>,
    pub pull_requests: bool,
    /// The merge target the default stands for.
    pub branch: String,
    /// Tickets merge into a local branch: there is no remote, or none was
    /// chosen.
    pub local: bool,
    /// Why the settings can't change now.
    pub blocked: Option<String>,
    /// The repository's branches; `None` while they load.
    pub branches: Option<RepoBranches>,
}

/// The remote, the branch tickets merge into and whether through pull
/// requests, each saved as it's picked.
pub(super) fn repository_rows(rows: RepositoryRows, cx: &App) -> AnyElement {
    let RepositoryRows {
        workspace,
        project,
        remote,
        target,
        pull_requests,
        branch,
        local,
        blocked,
        branches: found,
    } = rows;
    let theme = cx.theme().clone();
    let save = Rc::new(
        move |remote: &str,
              target: &str,
              pull_requests: bool,
              window: &mut Window,
              cx: &mut App| {
            workspace
                .update(cx, |w, cx| {
                    w.save_repository_settings(&project, remote, target, pull_requests, window, cx)
                })
                .ok();
        },
    );
    let default_name = if local {
        "Current branch"
    } else {
        "Remote default"
    };
    let default_label = match &target {
        Some(_) => default_name.to_string(),
        None if local => format!("{branch} (current)"),
        None => format!("{branch} (default)"),
    };
    let locked = blocked.is_some();
    let picker = |id: &'static str, icon: Lucide, label: String| {
        crate::design::compact_button(id)
            .icon(Icon::new(icon))
            .label(label)
            .xsmall()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .disabled(locked)
    };
    let (remote_icon, remote_label) = if local {
        (Lucide::Laptop, "None".to_string())
    } else {
        (Lucide::Cloud, remote.clone())
    };
    let remotes = picker("settings-remote", remote_icon, remote_label)
        .dropdown_menu({
            let (found, save, remote) = (found.clone(), save.clone(), remote.clone());
            move |mut menu, _, _| {
                let Some(found) = &found else {
                    return menu.item(PopupMenuItem::new("Loading…").disabled(true));
                };
                for name in found.remotes.keys() {
                    let (save, name) = (save.clone(), name.clone());
                    // Another remote merges into its own default.
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(!local && name == remote)
                            .on_click(move |_, window, cx| {
                                save(&name, "", pull_requests, window, cx)
                            }),
                    );
                }
                if !found.remotes.is_empty() {
                    menu = menu.separator();
                }
                let save = save.clone();
                menu.item(
                    PopupMenuItem::new("None (this computer only)")
                        .checked(local)
                        .on_click(move |_, window, cx| save("", "", false, window, cx)),
                )
            }
        })
        .into_any_element();
    let targets = picker(
        "settings-target",
        Lucide::GitBranch,
        target.clone().unwrap_or_else(|| default_label.clone()),
    )
    .dropdown_menu({
        let (save, remote, target) = (save.clone(), remote.clone(), target.clone());
        move |menu, _, _| {
            let default = {
                let (save, remote) = (save.clone(), remote.clone());
                PopupMenuItem::new(default_name)
                    .checked(target.is_none())
                    .on_click(move |_, window, cx| save(&remote, "", pull_requests, window, cx))
            };
            let mut menu = menu.item(default).separator();
            let branches = found.as_ref().and_then(|f| {
                if local {
                    Some(&f.local)
                } else {
                    f.remotes.get(&remote)
                }
            });
            let Some(branches) = branches else {
                return menu.item(PopupMenuItem::new("Loading…").disabled(true));
            };
            for branch in branches {
                let (save, remote, branch) = (save.clone(), remote.clone(), branch.clone());
                menu = menu.item(
                    PopupMenuItem::new(branch.clone())
                        .checked(target.as_deref() == Some(branch.as_str()))
                        .on_click(move |_, window, cx| {
                            save(&remote, &branch, pull_requests, window, cx)
                        }),
                );
            }
            menu
        }
    })
    .into_any_element();
    let switch = h_flex()
        .gap_2()
        .child(
            crate::design::switch("merge-pull-requests", cx)
                .checked(pull_requests && !local)
                .xsmall()
                .disabled(locked || local)
                .on_click({
                    let (save, remote, target) = (save.clone(), remote.clone(), target.clone());
                    move |checked: &bool, window, cx| {
                        save(
                            &remote,
                            target.as_deref().unwrap_or_default(),
                            *checked,
                            window,
                            cx,
                        )
                    }
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if local {
                    "Needs a GitHub remote"
                } else {
                    "Squash-merged once checks pass"
                }),
        )
        .into_any_element();
    v_flex()
        .gap_3()
        .child(labelled("Remote", remotes, &theme))
        .child(labelled("Merges into", targets, &theme))
        .child(labelled("Pull requests", switch, &theme))
        .when_some(blocked, |d, blocked| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(blocked),
            )
        })
        .into_any_element()
}

/// The GitHub issue sync's switch, its health with Sync now, and what it does.
pub(super) fn sync_rows(
    workspace: WeakEntity<Workspace>,
    project: String,
    sync: SyncPresentation,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let row = |label: &'static str| {
        h_flex().gap_3().child(
            div()
                .w(px(96.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(label),
        )
    };
    let health = if !sync.on {
        theme.muted_foreground
    } else if sync.failed {
        theme.danger
    } else {
        theme.success
    };
    v_flex()
        .gap_3()
        .child(
            row("GitHub issues").child(
                crate::design::switch("sync-issues", cx)
                    .checked(sync.on)
                    .xsmall()
                    // A sync that is on can still be turned off.
                    .disabled(sync.local && !sync.on)
                    .on_click({
                        let (workspace, project) = (workspace.clone(), project.clone());
                        move |checked: &bool, _, cx| {
                            workspace
                                .update(cx, |w, cx| w.set_issue_sync(&project, *checked, cx))
                                .ok();
                        }
                    }),
            ),
        )
        .child(
            row("Status")
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .text_xs()
                        .text_color(if sync.failed {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(crate::design::dot(7.).bg(health))
                        .child(div().min_w_0().child(sync.status.clone())),
                )
                .child(
                    crate::design::compact_button("sync-now")
                        .icon(Icon::new(Lucide::RotateCw))
                        .xsmall()
                        .ghost()
                        .tooltip("Sync now")
                        .disabled(!sync.on || sync.running)
                        .on_click(move |_, _, cx| {
                            workspace
                                .update(cx, |w, cx| w.request_issue_sync(&project, cx))
                                .ok();
                        }),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if sync.local {
                    "Needs a GitHub remote. Shares the board with your other computers \
                 through issues labelled “girard”."
                } else {
                    "Shares the board with your other computers through issues labelled \
                 “girard”. A ticket runs on the computer that starts it."
                }),
        )
        .into_any_element()
}

/// Whether remote URLs `a` and `b` name the same repository: GitHub's in
/// any protocol and case, others exactly.
fn same_repository(a: &str, b: &str) -> bool {
    match (crate::github::repo_path(a), crate::github::repo_path(b)) {
        (Some((a_host, a_path)), Some((b_host, b_path))) => {
            a_host.eq_ignore_ascii_case(&b_host) && a_path.eq_ignore_ascii_case(&b_path)
        }
        _ => a == b,
    }
}

/// A settings row: a 96px muted label, then `control`.
fn labelled(label: &'static str, control: impl IntoElement, theme: &Theme) -> Div {
    h_flex()
        .gap_3()
        .child(
            div()
                .w(px(96.))
                .flex_shrink_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(control))
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_repository_ignores_protocol_and_case() {
        let same = super::same_repository;
        assert!(same(
            "https://github.com/uxsoft/girard.git",
            "git@github.com:UXSoft/Girard.git"
        ));
        assert!(!same(
            "https://github.com/uxsoft/girard.git",
            "https://github.com/uxsoft/other.git"
        ));
        assert!(!same("", "https://github.com/uxsoft/girard.git"));
        assert!(same("/srv/git/app.git", "/srv/git/app.git"));
        assert!(!same("/srv/git/app.git", "/srv/git/other.git"));
    }
}
