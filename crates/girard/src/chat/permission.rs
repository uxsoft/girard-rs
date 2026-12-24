//! The card asking whether a tool may run: what it would do, and Allow,
//! Always allow, Trust and Deny.

use super::*;

pub(super) struct PermissionRow {
    pub tool_name: String,
    pub input: Value,
    pub reason: Option<String>,
    pub mcp_server: Option<String>,
    pub decision: Decision,
}

/// What a permission card's "Always allow" covers, in `scope`: "for the
/// rest of the session", "in every session of this project"...
fn always_tooltip(tool_name: &str, scope: &str) -> String {
    match tool_name {
        "Bash" => format!("Allow this exact command {scope}"),
        tool => format!("Allow {tool} {scope}"),
    }
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: PermissionRow,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let PermissionRow {
        tool_name,
        input,
        reason,
        mcp_server,
        decision,
    } = row;
    let sid = session.read(cx).record.id.clone();
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let pending = decision == Decision::Pending;
    let trust = pending
        .then(|| {
            session
                .read(cx)
                .trust_target(mcp_server.as_deref())
                .map(str::to_string)
        })
        .flatten();
    let respond = |choice: PermissionChoice| {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.respond_permission(ix, choice, cx));
        }
    };
    let (for_project, for_all) = session.read(cx).saved_choices(&tool_name, &input);
    let edited = session.read(cx).edit_paths(ix);
    let keys = session.read(cx).shows_keys(ix);
    card(&theme, pending, cx)
        .child(
            h_flex()
                .gap_2()
                .child(match edited.is_empty() {
                    true => icon_tile(IconName::SquareTerminal, &brand),
                    false => icon_tile(gpui_kit::assets::IconName::Pencil, &brand),
                })
                .child(div().font_semibold().child(format!("Allow {tool_name}?"))),
        )
        .child(match edited {
            paths if paths.is_empty() => mono_block(
                SharedString::from(format!("permission-input-{sid}-{ix}")),
                clip(&tool_summary(&tool_name, &input), 2000),
                cx,
            )
            .into_any_element(),
            paths => edit::render(session, ix, paths, true, window, cx),
        })
        .when_some(reason, |d, r| {
            d.child(crate::form::muted(
                SelectableText::new(
                    SharedString::from(format!("permission-reason-{sid}-{ix}")),
                    r,
                )
            , &theme))
        })
        .child(if let Some(field) = refuse::render(session, ix, cx) {
            field
        } else if pending {
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    crate::design::button(("allow", ix))
                        .label("Allow")
                        .small()
                        .primary()
                        .when(keys, |b| b.child(design::key_hint("↵", KeyOn::Accent, cx)))
                        .on_click(respond(PermissionChoice::Allow)),
                )
                .child(
                    crate::design::button(("always", ix))
                        .label("Always allow")
                        .small()
                        .secondary()
                        .tooltip(always_tooltip(&tool_name, "for the rest of the session"))
                        .when(keys, |b| b.child(design::key_hint("⇧↵", KeyOn::Filled, cx)))
                        .on_click(respond(PermissionChoice::AllowAlways)),
                )
                .when(for_project, |d| {
                    d.child(
                        crate::design::button(("always-project", ix))
                            .label("This project")
                            .small()
                            .secondary()
                            .tooltip(always_tooltip(
                                &tool_name,
                                "in every session of this project, saved",
                            ))
                            .on_click(respond(PermissionChoice::AllowAlwaysProject)),
                    )
                })
                // Only an exact command: a whole tool is never allowed
                // everywhere in one click.
                .when(for_all, |d| {
                    d.child(
                        crate::design::button(("always-global", ix))
                            .label("All projects")
                            .small()
                            .secondary()
                            .tooltip(always_tooltip(&tool_name, "in every project, saved"))
                            .on_click(respond(PermissionChoice::AllowAlwaysGlobal)),
                    )
                })
                .when_some(trust, |d, server| {
                    d.child(
                        crate::design::button(("trust", ix))
                            .label(format!("Trust {server}"))
                            .small()
                            .secondary()
                            .tooltip("Run all of this MCP server's tools without asking, in every session")
                            .on_click(respond(PermissionChoice::TrustServer)),
                    )
                })
                .child(
                    crate::design::button(("deny", ix))
                        .label("Deny")
                        .small()
                        .ghost()
                        .when(keys, |b| b.child(design::key_hint("Esc", KeyOn::Plain, cx)))
                        .on_click(refuse::start(session, ix)),
                )
                .into_any_element()
        } else {
            decided(&theme, decision, remote_mark(session.read(cx), ix))
        })
        .into_any_element()
}
