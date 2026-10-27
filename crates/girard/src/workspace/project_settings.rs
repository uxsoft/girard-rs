//! A project's settings in one dialog: its icon and folder, the repository
//! settings and issue sync the board's popovers also hold (the rows are
//! shared), and a summary of its worktree setup.

use std::cell::RefCell;

use super::kanban_ui::SyncPresentation;
use super::*;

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
}

pub(super) struct ProjectSettings {
    workspace: WeakEntity<Workspace>,
    project: String,
    branches: Rc<RefCell<Option<RepoBranches>>>,
    _workspace_changed: Subscription,
}

impl ProjectSettings {
    fn new(
        workspace: &Entity<Workspace>,
        project: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let branches = Rc::default();
        load_repository_branches(path, Rc::clone(&branches), cx.weak_entity(), cx);
        Self {
            workspace: workspace.downgrade(),
            project,
            branches,
            _workspace_changed: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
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
        let icon = h_flex()
            .gap_2()
            .child(
                crate::design::compact_button("project-icon-choose")
                    .label("Change icon…")
                    .xsmall()
                    .outline()
                    .on_click(self.act(Workspace::pick_project_icon)),
            )
            .when(model.icon.is_some(), |d| {
                d.child(
                    crate::design::compact_button("project-icon-remove")
                        .label("Remove icon")
                        .xsmall()
                        .ghost()
                        .on_click(self.act(|w, id, window, cx| {
                            w.set_project_icon(&id, crate::agents::IconChange::Remove, window, cx)
                        })),
                )
            });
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
            .child(labelled("Icon", icon, theme))
            .child(labelled("Folder", folder, theme))
            .into_any_element()
    }

    fn render_worktree(&self, worktree: &store::WorktreeConfig, theme: &Theme) -> AnyElement {
        let mut parts = Vec::new();
        match worktree.copy.len() {
            0 => {}
            1 => parts.push("1 copy pattern".to_string()),
            n => parts.push(format!("{n} copy patterns")),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(project_icon(model.icon.clone(), px(40.), &theme))
            .child(
                div()
                    .min_w_0()
                    .text_lg()
                    .font_semibold()
                    .truncate()
                    .child(model.name.clone()),
            );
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
            .size_full()
            .gap_3()
            .child(header)
            .child(
                div()
                    .id("project-settings-content")
                    .h((window.viewport_size().height - px(240.))
                        .min(crate::design::layout_px(520.))
                        .max(px(120.)))
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .min_h(px(120.))
                    .overflow_y_scroll()
                    .pr_1()
                    .child(
                        v_flex()
                            .gap_4()
                            .child(section("General", self.render_general(&model, &theme)))
                            .child(section("Repository", repository))
                            .child(section("Sync", sync))
                            .child(section(
                                "Worktree setup",
                                self.render_worktree(&model.worktree, &theme),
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
        let Some(path) = self.project(&project_id).map(|p| p.path.clone()) else {
            return;
        };
        self.refresh_repository(&project_id, cx);
        let workspace = cx.entity();
        let view = cx.new(|cx| ProjectSettings::new(&workspace, project_id, path, cx));
        window.open_movable_dialog(cx, "Project settings", move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(WIDTH))
                .child(view.clone())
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
            crate::design::switch("merge-pull-requests")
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
                crate::design::switch("sync-issues")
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
                        .child(div().flex_shrink_0().size(px(7.)).rounded_full().bg(health))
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
