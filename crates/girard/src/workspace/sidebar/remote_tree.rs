//! Remote computers in the sidebar (design A): a fold of each paired
//! computer and its sessions in the tree, and a rail tile with the same in
//! its menu. A session opens in the main pane as a
//! [`RemoteSessionView`].

use super::*;
use crate::design::px;
use crate::remote::client::conn::ConnStatus;
use crate::remote::client::dialogs::AddComputerDialog;
use crate::remote::client::view::RemoteSessionView;
use crate::remote::client::{self, Computer};
use remote_protocol::rpc::{SessionStatus, SessionSummary};

/// The local status a remote session's mark is drawn as.
fn local_status(status: SessionStatus) -> Status {
    match status {
        SessionStatus::Working => Status::Working,
        SessionStatus::NeedsInput => Status::NeedsInput,
        SessionStatus::Error => Status::Error,
        _ => Status::Idle,
    }
}

/// What a computer's status is called, and whether it is reachable.
fn connection_label(computer: &Computer) -> Option<&'static str> {
    match &computer.status {
        ConnStatus::Online => None,
        ConnStatus::Connecting => Some("Connecting"),
        ConnStatus::Waiting {
            unreachable: true, ..
        } => Some("Offline"),
        ConnStatus::Waiting { .. } => Some("Reconnecting"),
    }
}

/// What the tree shows of one computer, read out of [`RemoteComputers`]
/// (`crate::remote::client::RemoteComputers`) for drawing.
struct ShownComputer {
    host_id: String,
    name: String,
    status: ConnStatus,
    label: Option<&'static str>,
    online: bool,
    attention: usize,
    /// Newest first, with their project's name.
    sessions: Vec<(SessionSummary, Option<String>)>,
}

impl ShownComputer {
    fn of(c: &Computer) -> Self {
        Self {
            host_id: c.host.host_id.clone(),
            name: c.host.name.clone(),
            status: c.status.clone(),
            label: connection_label(c),
            online: c.is_online(),
            attention: c.attention.len(),
            sessions: c
                .sessions_by_recency()
                .into_iter()
                .map(|s| {
                    let project = c.project_name(s.project_id.as_deref()).map(str::to_string);
                    (s.clone(), project)
                })
                .collect(),
        }
    }
}

impl Workspace {
    /// Shows `session_id` on `host_id` in the main pane.
    pub(crate) fn open_remote_session(
        &mut self,
        host_id: &str,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.remote_view.as_ref().is_some_and(|v| {
            let v = v.read(cx);
            v.host_id(cx) == host_id && v.session_id(cx) == session_id
        });
        if !shown {
            let (host, session) = (host_id.to_string(), session_id.to_string());
            let header = self.header.clone();
            self.remote_view =
                Some(cx.new(|cx| RemoteSessionView::new(&host, &session, header, window, cx)));
        }
        self.settings.active_board = None;
        self.settings.home.open = false;
        self.settings.all_boards.open = false;
        self.switch_chat_search(None, cx);
        self.save_settings();
        cx.notify();
    }

    /// The remote session shown, as `(host, session)`.
    pub(crate) fn remote_shown(&self, cx: &App) -> Option<(String, String)> {
        let view = self.remote_view.as_ref()?.read(cx);
        Some((view.host_id(cx), view.session_id(cx)))
    }

    pub(crate) fn open_add_computer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        AddComputerDialog::open(window, cx);
    }

    fn toggle_remote_fold(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let folded = &mut self.settings.remote_folded;
        match folded.iter().position(|h| h == host_id) {
            Some(at) => {
                folded.remove(at);
            }
            None => folded.push(host_id.to_string()),
        }
        self.save_settings();
        cx.notify();
    }

    pub(super) fn render_remote_fold(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let computers = client::computers(cx);
        let shown = self.remote_shown(cx);
        let heading = h_flex()
            .gap_1()
            .items_center()
            .pl_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Remote computers"),
            )
            .child(
                crate::design::compact_button("tree-add-computer")
                    .icon(IconName::Plus)
                    .xsmall()
                    .ghost()
                    .tooltip("Add a remote computer")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_add_computer(window, cx)),
                    ),
            );
        let mut fold = v_flex().gap_0p5().child(heading);
        if let Some(error) = computers.read(cx).file_error() {
            fold = fold.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(error.to_string()),
            );
        }
        let list: Vec<ShownComputer> = computers
            .read(cx)
            .computers()
            .iter()
            .map(ShownComputer::of)
            .collect();
        if list.is_empty() {
            return fold.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Control Girard on another computer"),
            );
        }
        for computer in list {
            let host_id = computer.host_id.clone();
            let open = !self.settings.remote_folded.contains(&host_id);
            fold = fold.child(self.render_computer_row(&computer, open, theme, window, cx));
            let t = crate::motion::progress(
                SharedString::from(format!("remote-unfold-{host_id}")),
                open,
                crate::motion::normal(cx),
                window,
                cx,
            );
            if t > 0. {
                let mut rows = v_flex().gap_0p5();
                for (session, project) in &computer.sessions {
                    let project = project.clone();
                    let active = shown.as_ref() == Some(&(host_id.clone(), session.id.clone()));
                    rows = rows.child(div().pl(px(TREE_INDENT)).child(
                        self.render_remote_session_row(
                            &host_id, session, project, active, theme, cx,
                        ),
                    ));
                }
                if computer.sessions.is_empty() {
                    rows = rows.child(
                        div()
                            .pl(px(TREE_INDENT + 8.))
                            .py_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if computer.online {
                                "No sessions"
                            } else {
                                "Its sessions show once it's connected"
                            }),
                    );
                }
                fold = fold.child(crate::motion::unfold(
                    SharedString::from(format!("remote-rows-{host_id}")),
                    t,
                    rows.into_any_element(),
                ));
            }
        }
        fold
    }

    fn render_computer_row(
        &self,
        computer: &ShownComputer,
        open: bool,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let brand = design::brand(cx);
        let host_id = computer.host_id.clone();
        let label = computer.label;
        let attention = computer.attention;
        let status: AnyElement = match &computer.status {
            ConnStatus::Online => div()
                .size(px(7.))
                .rounded_full()
                .bg(theme.success)
                .into_any_element(),
            ConnStatus::Waiting {
                unreachable: true, ..
            } => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Offline")
                .into_any_element(),
            _ => design::stepped_spinner(theme.muted_foreground).into_any_element(),
        };
        let chevron = crate::motion::chevron(
            SharedString::from(format!("remote-host-{host_id}-fold")),
            open,
            window,
            cx,
        );
        let toggle = host_id.clone();
        h_flex()
            .id(SharedString::from(format!("remote-host-{host_id}")))
            .h(px(design::CONTROL))
            .w_full()
            .gap_2()
            .pl_2()
            .pr_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            .when_some(label, |d, label| {
                let tip = format!("{} · {label}", computer.name);
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_remote_fold(&toggle, cx)))
            .child(
                chevron
                    .size(px(design::ROW_ICON))
                    .text_color(theme.muted_foreground),
            )
            .child(
                Icon::new(Lucide::Monitor)
                    .size(px(design::ROW_ICON))
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .when(!computer.online, |d| d.text_color(theme.muted_foreground))
                    .child(computer.name.clone()),
            )
            .when(attention > 0, |d| {
                d.child(
                    div()
                        .px_1p5()
                        .rounded(px(9.))
                        .bg(brand.accent_soft)
                        .text_color(brand.accent_text)
                        .text_xs()
                        .font_semibold()
                        .child(attention.to_string()),
                )
            })
            .child(status)
            .context_menu(self.computer_menu(&host_id, cx))
            .into_any_element()
    }

    fn computer_menu(
        &self,
        host_id: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let host_id = host_id.to_string();
        let this = cx.entity().downgrade();
        move |menu, _, cx| {
            let (rename, reconnect, forget) = (host_id.clone(), host_id.clone(), host_id.clone());
            let this = this.clone();
            menu.item(
                PopupMenuItem::new("Rename…")
                    .icon(Icon::new(Lucide::Pencil))
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| this.rename_computer(&rename, window, cx))
                            .ok();
                    }),
            )
            .item(
                PopupMenuItem::new("Reconnect")
                    .icon(Icon::new(Lucide::RefreshCw))
                    .on_click(move |_, _, cx| {
                        client::computers(cx).read(cx).reconnect(&reconnect);
                    }),
            )
            .separator()
            .item(
                crate::design::danger_menu_item("Forget this computer", false, None, cx).on_click(
                    move |_, _, cx| {
                        client::computers(cx).update(cx, |c, cx| c.forget(&forget, cx));
                    },
                ),
            )
        }
    }

    fn rename_computer(&mut self, host_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let computers = client::computers(cx);
        let current = computers
            .read(cx)
            .computer(host_id)
            .map(|c| c.host.name.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx).default_value(current)
        });
        let host = host_id.to_string();
        window.open_dialog(cx, move |dialog, _, _| {
            let (input, host, computers) = (input.clone(), host.clone(), computers.clone());
            dialog
                .title("Rename computer")
                .w(crate::design::layout_px(360.))
                .child(gpui_kit::component::input::Input::new(&input))
                .footer(
                    h_flex().w_full().justify_end().child(
                        crate::design::button("rename-computer-save")
                            .label("Rename")
                            .primary()
                            .on_click(move |_, window, cx| {
                                let name = input.read(cx).value().to_string();
                                computers.update(cx, |c, cx| c.rename(&host, name, cx));
                                window.close_dialog(cx);
                            }),
                    ),
                )
        });
    }

    fn render_remote_session_row(
        &self,
        host_id: &str,
        session: &SessionSummary,
        project: Option<String>,
        active: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = local_status(session.status);
        let (host, id) = (host_id.to_string(), session.id.clone());
        let row = h_flex()
            .id(SharedString::from(format!(
                "remote-session-{host_id}-{}",
                session.id
            )))
            .h(px(design::CONTROL))
            .w_full()
            .gap_2()
            .pl_2()
            .pr_1()
            .rounded(theme.radius)
            .cursor_pointer()
            .when(active, |d| {
                d.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
            })
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_remote_session(&host, &id, window, cx)
            }))
            .child(
                div()
                    .w(px(design::ROW_ICON))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(status_mark(status, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .truncate()
                    .child(session.title.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(TAG_MAX_WIDTH))
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if status == Status::NeedsInput {
                        "Needs you".to_string()
                    } else {
                        project.unwrap_or_default()
                    }),
            );
        // A plain row is only clickable in tests with this.
        #[cfg(test)]
        let row = row.test_support();
        row.into_any_element()
    }

    pub(super) fn render_remote_tile(
        &self,
        badge: &dyn Fn(Status) -> Option<Div>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let computers = client::computers(cx);
        let c = computers.read(cx);
        let attention = c.attention_count();
        let status = if attention > 0 {
            Status::NeedsInput
        } else if c
            .computers()
            .iter()
            .flat_map(|c| &c.sessions)
            .any(|s| s.status == SessionStatus::Working)
        {
            Status::Working
        } else {
            Status::Idle
        };
        let tooltip = match attention {
            0 => "Remote computers".to_string(),
            n => format!("Remote computers · {n} need you"),
        };
        rail_menu_button(
            "rail-remote".into(),
            "Remote computers".into(),
            tooltip,
            self.remote_view.is_some(),
            theme,
        )
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(Lucide::Monitor)
                        .size(px(18.))
                        .text_color(theme.muted_foreground),
                )
                .children(badge(status)),
        )
        .dropdown_menu_with_anchor(Anchor::LeftCenter, self.remote_menu(cx))
        .into_any_element()
    }

    fn remote_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        move |menu, window, cx| {
            let computers = client::computers(cx);
            let mut menu =
                rail_menu(menu, window, cx).item(menu_heading("Remote computers".into()));
            let list: Vec<(String, String, Option<&'static str>, Vec<SessionSummary>)> = computers
                .read(cx)
                .computers()
                .iter()
                .map(|c| {
                    let sessions = c
                        .sessions_by_recency()
                        .into_iter()
                        .take(8)
                        .cloned()
                        .collect();
                    (
                        c.host.host_id.clone(),
                        c.host.name.clone(),
                        connection_label(c),
                        sessions,
                    )
                })
                .collect();
            for (host_id, name, label, sessions) in list {
                let heading = match label {
                    Some(label) => format!("{name} · {label}"),
                    None => name,
                };
                menu = menu.separator().item(
                    PopupMenuItem::element(move |_, cx| {
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(Icon::new(Lucide::Monitor).xsmall())
                            .child(heading.clone())
                    })
                    .disabled(true),
                );
                for session in sessions {
                    let (this, host, id) = (this.clone(), host_id.clone(), session.id.clone());
                    let status = local_status(session.status);
                    let title = session.title.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(design::ROW_ICON))
                                        .flex()
                                        .justify_center()
                                        .child(status_mark(status, cx)),
                                )
                                .child(div().max_w(px(260.)).truncate().child(title.clone()))
                        })
                        .on_click(move |_, window, cx| {
                            this.update(cx, |this, cx| {
                                this.open_remote_session(&host, &id, window, cx)
                            })
                            .ok();
                        }),
                    );
                }
            }
            let this = this.clone();
            menu.separator().item(
                PopupMenuItem::new("Add a remote computer…")
                    .icon(Icon::new(Lucide::Plus))
                    .on_click(move |_, window, cx| {
                        this.update(cx, |this, cx| this.open_add_computer(window, cx))
                            .ok();
                    }),
            )
        }
    }
}
