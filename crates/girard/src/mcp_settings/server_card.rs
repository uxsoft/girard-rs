//! A server's card in the list: where it stands, what it offers, and its
//! actions.

use super::offered::{offered_list, tool_chips};
use super::*;

impl McpSettings {
    /// A server's card; `busy` while a form is open.
    pub(super) fn render_server(
        &self,
        s: &McpServerConfig,
        health: &Health,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = s.id.clone();
        let btn = |suffix: &str| SharedString::from(format!("mcp-{suffix}-{id}"));
        let busy = busy || self.read_only;
        let attention = matches!(health, Health::Attention { .. });
        let tone = match health {
            Health::Attention {
                action: Some(Action::SignIn),
                ..
            } => theme.warning,
            Health::Attention { .. } => theme.danger,
            _ => theme.muted_foreground,
        };

        let action = match health {
            Health::Busy(_) if self.signing_in.contains_key(&s.id) => {
                let cancel = s.id.clone();
                Some(
                    crate::design::compact_button(btn("sign-in-cancel"))
                        .label("Cancel sign-in")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.signing_in.remove(&cancel);
                            cx.notify();
                        })),
                )
            }
            Health::Attention {
                action: Some(action),
                ..
            } => {
                let target = s.id.clone();
                let (suffix, label) = match action {
                    Action::SignIn => ("sign-in", "Sign in"),
                    Action::Retry => ("recheck", "Retry"),
                    Action::Edit => ("fix", "Edit"),
                };
                let action = *action;
                Some(
                    crate::design::compact_button(btn(suffix))
                        .label(label)
                        .xsmall()
                        .secondary()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| match action {
                            Action::SignIn => this.sign_in(target.clone(), cx),
                            Action::Retry => {
                                this.sign_in_errors.remove(&target);
                                this.hub.update(cx, |h, cx| h.recheck(&target, cx))
                            }
                            Action::Edit => this.open_form(Some(target.clone()), window, cx),
                        })),
                )
            }
            _ => None,
        };

        let signed_in = self.hub.read(cx).signed_in(&s.id);
        let checkable = s.enabled && !matches!(health, Health::Busy(_));
        let this = cx.entity().downgrade();
        let menu_id = s.id.clone();
        let oauth = s.oauth;
        let trusted = s.trusted;
        let menu = crate::design::compact_button(btn("menu"))
            .icon(IconName::Ellipsis)
            .xsmall()
            .ghost()
            .disabled(busy)
            .dropdown_menu(move |mut menu, _, _| {
                let act =
                    |f: fn(&mut McpSettings, &str, &mut Window, &mut Context<McpSettings>)| {
                        let (this, id) = (this.clone(), menu_id.clone());
                        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |this, cx| f(this, &id, window, cx)).ok();
                        }
                    };
                if checkable {
                    menu = menu.item(
                        PopupMenuItem::new("Check again")
                            .icon(IconName::RefreshCw)
                            .on_click(act(|this, id, _, cx| {
                                this.hub.update(cx, |h, cx| h.recheck(id, cx))
                            })),
                    );
                }
                menu = menu.item(PopupMenuItem::new("Edit…").on_click(act(
                    |this, id, window, cx| this.open_form(Some(id.to_string()), window, cx),
                )));
                let (label, trust): (_, fn(&mut McpSettings, &str, &mut Window, &mut Context<_>)) =
                    if trusted {
                        ("Ask before running its tools", |this, id, window, cx| {
                            this.set_trusted(id, false, window, cx)
                        })
                    } else {
                        (
                            "Trust: run its tools without asking",
                            |this, id, window, cx| this.set_trusted(id, true, window, cx),
                        )
                    };
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(Icon::new(Lucide::ShieldCheck))
                        .on_click(act(trust)),
                );
                if oauth && signed_in {
                    menu = menu.item(PopupMenuItem::new("Sign out").on_click(act(
                        |this, id, _, cx| this.hub.update(cx, |h, cx| h.sign_out(id, cx)),
                    )));
                }
                menu.separator().item(
                    PopupMenuItem::new("Remove server…")
                        .icon(Icon::new(Lucide::Trash))
                        .on_click(act(|this, id, window, cx| {
                            this.confirm_remove(id.to_string(), window, cx)
                        })),
                )
            });

        let toggle_id = s.id.clone();
        let header = h_flex()
            .gap_3()
            .child(
                Icon::new(match s.kind {
                    McpKind::Stdio => Lucide::SquareTerminal,
                    McpKind::Http => Lucide::Globe,
                })
                .size(px(18.))
                .text_color(theme.muted_foreground),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(s.name.clone()))
                            .children(match health {
                                Health::Running(report) => protocol_badge(&s.id, report, theme),
                                _ => None,
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(s.summary()),
                    ),
            )
            .children(match health {
                Health::Running(_) => Some(
                    div()
                        .text_xs()
                        .text_color(theme.success)
                        .child("Connected")
                        .into_any_element(),
                ),
                Health::Busy(text) if !self.signing_in.contains_key(&s.id) => Some(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Spinner::new().xsmall())
                        .child(text.clone())
                        .into_any_element(),
                ),
                _ => None,
            })
            .children(action)
            .child(
                crate::design::switch(btn("enabled"), cx)
                    .checked(s.enabled)
                    .small()
                    .disabled(busy)
                    .tooltip(if s.enabled { "On" } else { "Off" })
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        if let Err(err) = this
                            .hub
                            .update(cx, |h, cx| h.set_enabled(&toggle_id, *checked, cx))
                        {
                            window.push_notification(format!("Couldn't save: {err:#}"), cx);
                        }
                    })),
            )
            .child(menu);

        // The keychain values it gets, and its OAuth state.
        let mut secrets: Vec<String> = s.value_names.clone();
        if s.oauth && signed_in {
            secrets.push("OAuth: signed in".into());
        }
        let notice = match health {
            Health::Attention { note, .. } => Some((note.clone(), tone)),
            Health::Busy(text) if self.signing_in.contains_key(&s.id) => {
                Some((text.clone(), theme.muted_foreground))
            }
            _ => None,
        };
        v_flex()
            .p_3()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(if attention {
                tone.opacity(0.5)
            } else {
                theme.border
            })
            .when(matches!(health, Health::Off), |d| d.opacity(0.7))
            .child(header)
            .when(s.trusted, |d| {
                d.child(
                    h_flex()
                        .pl(px(30.))
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::ShieldCheck).size(px(12.)))
                        .child("Trusted: its tools run without asking"),
                )
            })
            .when(!secrets.is_empty(), |d| {
                d.child(
                    h_flex()
                        .pl(px(30.))
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::KeyRound).size(px(12.)))
                        .child(secrets.join(", ")),
                )
            })
            .children(match health {
                Health::Running(report) => self.capabilities(&s.id, report, theme, cx),
                _ => None,
            })
            .children(notice.map(|(text, color)| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(color.opacity(0.08))
                    .text_xs()
                    .child(
                        Icon::new(if color == theme.danger {
                            IconName::CircleAlert
                        } else {
                            IconName::Info
                        })
                        .size(px(14.))
                        .text_color(color),
                    )
                    .child(div().flex_1().min_w_0().whitespace_normal().child(text))
            }))
            .into_any_element()
    }

    /// What a running server offers: a Tools · Skills · Prompts switch with
    /// the Tasks and Apps markers beside it, and the chosen list under it.
    /// `None` when it offers nothing to list.
    pub(super) fn capabilities(
        &self,
        id: &str,
        report: &ServerReport,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tabs: Vec<(CapTab, &str, usize)> = [
            (CapTab::Tools, "Tools", report.tools.len()),
            (CapTab::Skills, "Skills", report.skills.len()),
            (CapTab::Prompts, "Prompts", report.prompts.len()),
        ]
        .into_iter()
        .filter(|(_, _, n)| *n > 0)
        .collect();
        let first = tabs.first()?.0;
        let chosen = self
            .tabs
            .get(id)
            .copied()
            .filter(|t| tabs.iter().any(|(tab, _, _)| tab == t))
            .unwrap_or(first);
        let switch = crate::design::segmented(cx).children(tabs.iter().map(|&(tab, label, n)| {
            let target = id.to_string();
            crate::design::segment(
                SharedString::from(format!("mcp-tab-{label}-{id}")),
                tab == chosen,
                cx,
            )
            .label(format!("{label} {n}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tabs.insert(target.clone(), tab);
                cx.notify();
            }))
        }));
        let row = h_flex()
            .pl(px(30.))
            .gap_2p5()
            .child(switch)
            .child(div().flex_1())
            .when(report.tasks, |d| {
                d.child(extension_marker(
                    format!("mcp-tasks-{id}").into(),
                    Lucide::Clock,
                    "Tasks",
                    "Long tool calls run as tasks",
                    theme,
                ))
            })
            .when(report.apps, |d| {
                d.child(extension_marker(
                    format!("mcp-apps-{id}").into(),
                    Lucide::AppWindow,
                    "Apps",
                    "Its tools come with screens of their own, which Claude's apps can show",
                    theme,
                ))
            });
        let panel = match chosen {
            CapTab::Tools => tool_chips(id, &report.tools, theme),
            CapTab::Prompts => offered_list(id, &report.prompts, theme),
            CapTab::Skills => v_flex()
                .gap_2()
                .child(offered_list(id, &report.skills, theme))
                .child(
                    div()
                        .pl(px(30.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            "Claude Code loads a skill when it fits the task. Codex and Copilot \
                             don't read MCP skills yet.",
                        ),
                )
                .into_any_element(),
        };
        Some(
            v_flex()
                .gap_2p5()
                .child(row)
                .child(panel)
                .into_any_element(),
        )
    }
}

/// The `MCP <revision>` badge beside a running server's name.
pub(super) fn protocol_badge(id: &str, report: &ServerReport, theme: &Theme) -> Option<AnyElement> {
    let version = report.protocol.clone()?;
    let tip: SharedString = if report.modern {
        format!("Speaks MCP {version}").into()
    } else {
        "An older MCP revision. It works; agents use the 2025 handshake with it.".into()
    };
    Some(
        div()
            .id(SharedString::from(format!("mcp-protocol-{id}")))
            .flex_shrink_0()
            .px(px(5.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .text_color(theme.muted_foreground)
            .child(format!("MCP {version}"))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .into_any_element(),
    )
}

/// A marker for an extension a server speaks, such as Tasks.
pub(super) fn extension_marker(
    id: SharedString,
    icon: Lucide,
    label: &'static str,
    tip: &'static str,
    theme: &Theme,
) -> AnyElement {
    h_flex()
        .id(id)
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(Icon::new(icon).size(px(12.)))
        .child(label)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
        })
        .into_any_element()
}
