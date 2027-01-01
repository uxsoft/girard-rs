//! The settings dialog and the project settings.

use super::*;
use crate::movable_dialog::FitChildExt as _;

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/girard-tools-ui-test"]
fn girard_tools_ui_preview() {
    use crate::{girard_tools, settings_dialog::SettingsDialog, store};
    let output = preview_output("girard-tools-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((1240., 1100.));
        cx.run_until_parked();
        let settings = cx
            .update_window(handle.into(), |_, window, cx| {
                let dialog = workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                });
                dialog.update(cx, |s, _| s.preview_girard_tools(&[0]));
                let shown = dialog.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Settings")
                        .w(design::layout_px(crate::settings_dialog::WIDTH))
                        .fit_child(shown.clone())
                });
                dialog
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // A tool's switch turns off only that tool.
            window.click("tool-send_message", cx);
            assert!(!girard_tools::enabled("send_message", cx));
            assert!(girard_tools::any_enabled(cx));
            // The group switch turns off its tools without collapsing it.
            window.click(("tool-group", 0usize), cx);
            assert!(!girard_tools::enabled("intercom", cx));
            assert!(settings.read(cx).tools_open_contains(0));
            // The other groups' tools stay on.
            assert!(girard_tools::any_enabled(cx));
            window.click(("tool-group", 1usize), cx);
            window.click(("tool-group", 2usize), cx);
            // Like the groups below the fold.
            assert!(girard_tools::any_enabled(cx));
            let below = ["search", "skills", "wakeups", "mcp"];
            for id in below {
                girard_tools::set_enabled(id, false, window, cx);
            }
            assert!(!girard_tools::any_enabled(cx));
            for id in below {
                girard_tools::set_enabled(id, true, window, cx);
            }
            window.click(("tool-group", 2usize), cx);
            window.click(("tool-group", 1usize), cx);
            assert!(girard_tools::enabled("tickets", cx));
            assert!(girard_tools::enabled("canvas", cx));
            assert!(girard_tools::enabled("mcp", cx));
            window.render_frame(cx);
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.save_shot(
            handle,
            output.join(format!("girard-tools-{appearance}.png")),
        );
        let saved = std::fs::read_to_string(store::data_dir().join("girard_tools.json")).unwrap();
        assert!(saved.contains("intercom") && saved.contains("send_message"));
        // The Web Search group picks the provider; Serper asks for its key.
        let search = crate::local_server::TOOL_GROUPS
            .iter()
            .position(|g| g.id == crate::local_server::SEARCH_GROUP)
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| {
                s.preview_girard_tools(&[search]);
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        // The group opens with an animation; scroll its options into view.
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                ("tool-group", search),
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-400.))),
                cx,
            );
            window.render_frame(cx);
            window.click("serper", cx);
            assert_eq!(
                crate::search_tool::provider(cx),
                web_search::Provider::Serper
            );
            window.render_frame(cx);
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.save_shot(handle, output.join(format!("web-search-{appearance}.png")));
        let saved = std::fs::read_to_string(store::data_dir().join("web_search.json")).unwrap();
        assert!(saved.contains("serper"), "{saved}");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("duckduckgo", cx);
            assert_eq!(
                crate::search_tool::provider(cx),
                web_search::Provider::DuckDuckGo
            );
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| {
                s.preview_girard_tools(&[0, search]);
                cx.notify();
            });
            window.scroll(
                ("tool-group", search),
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(2000.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("tool-group", 0usize), cx);
            window.render_frame(cx);
            window.click("tool-send_message", cx);
            assert!(girard_tools::enabled("send_message", cx));
            assert!(girard_tools::enabled("intercom", cx));
        })
        .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/mcp-card-ui-test"]
fn mcp_card_ui_preview() {
    use crate::workspace::peer_mcp::PeerReply;
    use crate::{
        local_server::{McpCall, McpChange},
        mcp::McpKind,
        session::Status,
        store::{self, ChatItem, Decision},
    };
    use futures::FutureExt as _;
    let output = preview_output("mcp-card-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("MCP preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace, session) =
            cx.open_workspace_with((1000., 760.), |w, window, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.role = crate::store::SessionRole::Orchestrator;
                record.title = "Orchestrator".into();
                let session = w.add_test_session(record, window, cx);
                w.active = Some(session.clone());
                w.settings.ui.active_board = None;
                w.settings.ui.canvas_open = false;
                cx.notify();
                session
            });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        let create = || McpCall::Create {
            id: None,
            change: McpChange {
                name: Some("GitHub".into()),
                kind: Some(McpKind::Stdio),
                command: Some("npx".into()),
                args: Some(vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-github".into(),
                ]),
                secret_names: Some(vec!["GITHUB_PERSONAL_ACCESS_TOKEN".into()]),
                reason: Some("To read this repository's issues and pull requests.".into()),
                ..Default::default()
            },
        };
        let ask = |cx: &mut HeadlessAppContext| {
            let reply = cx
                .update_window(handle.into(), |_, _, cx| {
                    workspace.update(cx, |w, cx| w.mcp_call(&session, create(), false, cx))
                })
                .unwrap();
            let PeerReply::Later(answer) = reply else {
                panic!("an approval request answers later");
            };
            cx.run_until_parked();
            answer
        };
        let last = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let s = session.read(cx);
                (
                    s.status(),
                    s.record.items.len() - 1,
                    s.record.items.last().cloned(),
                )
            })
        };

        // The request waits for the user in a card, naming the secret.
        let mut answer = ask(&mut cx);
        let (status, ix, item) = last(&mut cx);
        assert_eq!(status, Status::NeedsInput);
        let Some(ChatItem::McpRequest {
            request, decision, ..
        }) = item
        else {
            panic!("expected an MCP request card");
        };
        assert_eq!(decision, Decision::Pending);
        assert_eq!(
            request["secrets"],
            serde_json::json!(["GITHUB_PERSONAL_ACCESS_TOKEN"])
        );
        assert_eq!(request["id"], "github");
        assert!((&mut answer).now_or_never().is_none());
        shot(&mut cx, "mcp-create");

        // Denying answers the agent and changes nothing.
        cx.update(|cx| session.update(cx, |s, cx| s.decide_mcp_request(ix, false, Vec::new(), cx)));
        cx.run_until_parked();
        let denied = (&mut answer).now_or_never().unwrap().unwrap();
        assert_eq!(denied["status"], "denied");
        assert!(cx.update(|cx| workspace.read(cx).mcp.read(cx).servers().is_empty()));
        assert_ne!(last(&mut cx).0, Status::NeedsInput);
        shot(&mut cx, "mcp-denied");

        // A call the harness gives up on cancels its card.
        drop(ask(&mut cx));
        cx.run_until_parked();
        let (status, _, item) = last(&mut cx);
        assert!(matches!(
            item,
            Some(ChatItem::McpRequest {
                decision: Decision::Cancelled,
                ..
            })
        ));
        assert_ne!(status, Status::NeedsInput);
        assert!(cx.update(|cx| workspace.read(cx).pending_asks.is_empty()));
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/marketplace-ui-test"]
fn marketplace_ui_preview() {
    use crate::marketplace_settings::{Filter, PluginFilter};
    use crate::{marketplace, settings_dialog::SettingsDialog, store};
    let output = preview_output("marketplace-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    // A local marketplace: one server added in a click, one asking for a
    // key, one for a path, and one signing in with OAuth.
    let fixture = temp.path().join("marketplace");
    let tile = |color: &str, glyph: &str| {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="#{color}"/><g fill="#fff">{glyph}</g></svg>"##
        )
    };
    let servers = [
        (
            "playwright",
            r#"{"name":"Playwright","description":"Drive a real browser: open pages, click, fill in forms and read page snapshots.","homepage":"https://github.com/microsoft/playwright-mcp","kind":"stdio","command":"npx","args":["-y","@playwright/mcp@latest"]}"#,
            tile("2EAD33", r#"<path d="M8 5.5v13l10.5-6.5z"/>"#),
        ),
        (
            "brave-search",
            r#"{"name":"Brave Search","description":"Web, news, image and local search with the Brave Search API.","homepage":"https://github.com/brave/brave-search-mcp-server","kind":"stdio","command":"npx","args":["-y","@brave/brave-search-mcp-server"],"secrets":[{"name":"BRAVE_API_KEY","label":"API key","description":"A Brave Search API key. The free plan is enough to start.","link":"https://api-dashboard.search.brave.com/app/keys"}]}"#,
            tile("FB542B", r#"<circle cx="12" cy="12" r="6"/>"#),
        ),
        (
            "sqlite",
            r#"{"name":"SQLite","description":"Query and change a local SQLite database file.","kind":"stdio","command":"uvx","args":["mcp-server-sqlite","--db-path","{db_path}"],"inputs":[{"id":"db_path","label":"Database file","placeholder":"/home/me/data/app.db","description":"The full path of the .db file."}]}"#,
            tile(
                "003B57",
                r#"<rect x="7" y="6" width="10" height="12" rx="2"/>"#,
            ),
        ),
        (
            "linear",
            r#"{"name":"Linear","description":"Find, create and update Linear issues, projects and comments.","homepage":"https://linear.app/docs/mcp","kind":"http","url":"https://mcp.linear.app/mcp","oauth":true}"#,
            tile(
                "5E6AD2",
                r#"<path d="M6 13l5 5H8a2 2 0 0 1-2-2zM6 9l9 9h-2L6 11zM8 6l10 10v-2L10 6z"/>"#,
            ),
        ),
    ];
    for (id, json, icon) in &servers {
        let folder = fixture.join("mcp").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mcp.json"), json).unwrap();
        std::fs::write(folder.join("icon.svg"), icon).unwrap();
    }
    let entries = marketplace::load(&fixture);
    assert_eq!(entries.len(), servers.len());
    assert!(entries.iter().all(|e| e.icon.is_some()));
    // `MARKETPLACE_URL` shows a real marketplace instead, to check its icons.
    let entries = match std::env::var("MARKETPLACE_URL") {
        Ok(url) => {
            let clone = temp.path().join("real");
            crate::git::git(
                temp.path(),
                &["clone", "--depth", "1", &url, clone.to_str().unwrap()],
            )
            .unwrap();
            marketplace::load(&clone)
        }
        Err(_) => entries,
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((900., 900.));
        cx.run_until_parked();
        let shown = entries.clone();
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, cx| {
                s.preview_marketplace(shown, Some("brave-search"), window, cx)
            });
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .fit_child(dialog.clone())
            });
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.save_shot(handle, output.join(format!("marketplace-{appearance}.png")));
        // The filters keep what they say, alphabetically as the marketplace
        // lists them.
        cx.update(|cx| {
            let market = dialog.read(cx).marketplace();
            for (filter, ids) in [
                (Filter::Ready, vec!["playwright"]),
                (Filter::Local, vec!["brave-search", "playwright", "sqlite"]),
                (Filter::Remote, vec!["linear"]),
                (Filter::Added, vec![]),
            ] {
                market.update(cx, |m, cx| m.set_filter(filter, cx));
                assert_eq!(market.read(cx).shown(cx), ids, "{filter:?}");
            }
        });
        // The plugins: one installed in Claude Code and Codex, whose Codex
        // hooks wait for approval; one not installed, its form open.
        let (plugins, overview) = plugin_fixture(temp.path());
        cx.update_window(handle.into(), |_, window, cx| {
            let market = dialog.read(cx).marketplace();
            market.update(cx, |m, cx| {
                m.preview_plugins(
                    plugins.clone(),
                    overview.clone(),
                    Some("repo-notes"),
                    window,
                    cx,
                )
            });
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.save_shot(
            handle,
            output.join(format!("marketplace-plugins-{appearance}.png")),
        );
        cx.update(|cx| {
            let market = dialog.read(cx).marketplace();
            for (filter, ids) in [
                (PluginFilter::All, vec!["repo-notes", "tokeneconomizer"]),
                (PluginFilter::Installed, vec!["tokeneconomizer"]),
                (
                    PluginFilter::For(agent_core::HarnessKind::Codex),
                    vec!["tokeneconomizer"],
                ),
            ] {
                market.update(cx, |m, cx| m.set_plugin_filter(filter, cx));
                assert_eq!(market.read(cx).shown_plugins(cx), ids, "{filter:?}");
            }
        });
        // The skills: one installed with a newer release upstream, one not.
        let skill_root = temp.path().join("skill-market");
        for (id, json, icon) in [
            (
                "archify",
                r#"{"name":"Archify","description":"Turn ideas, docs or codebases into validated interactive HTML diagrams and one-page explainers.","homepage":"https://github.com/tt-a1i/archify","source":"tt-a1i/archify","skills":[{"path":"archify"},{"path":"archify-pr"}],"requires":["node"]}"#,
                tile("0891B2", r#"<path d="M5 17l7-10 7 10z"/>"#),
            ),
            (
                "release-notes",
                r#"{"name":"Release notes","description":"Write release notes from the commits since the last tag.","source":"https://git.example/notes.git","track":"branch","skills":[{"path":"release-notes"}]}"#,
                tile(
                    "7C3AED",
                    r#"<rect x="7" y="6" width="10" height="12" rx="1"/>"#,
                ),
            ),
        ] {
            let folder = skill_root.join("skills").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("skill.json"), json).unwrap();
            std::fs::write(folder.join("icon.svg"), icon).unwrap();
        }
        let skill_entries = marketplace::load_skills(&skill_root);
        assert_eq!(skill_entries.len(), 2);
        let installs = std::collections::BTreeMap::from([(
            "archify".to_string(),
            crate::skills::MarketInstall {
                source: "https://github.com/tt-a1i/archify.git".into(),
                skills: vec!["archify".into(), "archify-pr".into()],
                version: "v3.4.0".into(),
                commit: "abc".into(),
            },
        )]);
        cx.update_window(handle.into(), |_, window, cx| {
            crate::skill_install::updates(cx).update(cx, |u, cx| {
                u.preview_available(
                    "archify",
                    crate::skill_install::Release {
                        version: "v3.5.0".into(),
                        git_ref: "v3.5.0".into(),
                        commit: "def".into(),
                    },
                    cx,
                )
            });
            let market = dialog.read(cx).marketplace();
            market.update(cx, |m, cx| {
                m.preview_skills(skill_entries.clone(), installs.clone(), window, cx)
            });
        })
        .unwrap();
        cx.frames(handle, 4, Duration::from_millis(250));
        cx.save_shot(
            handle,
            output.join(format!("marketplace-skills-{appearance}.png")),
        );
    }
}

/// Two plugins in a marketplace under `root`, and what the CLIs say of them.
fn plugin_fixture(
    root: &std::path::Path,
) -> (
    Vec<crate::marketplace::PluginEntry>,
    crate::plugins::Overview,
) {
    use crate::plugins::{Installed, Overview, PluginHook, Status};
    use agent_core::HarnessKind::*;
    let market = root.join("plugin-market");
    let plugins = [
        (
            "tokeneconomizer",
            r#"{"name":"TokenEconomizer","description":"Cuts agent cost in repositories you work in often: learned repository facts, pruning of unused tools and a guard against failing loops.","homepage":"https://github.com/microsoft/TokenEconomizer","source":"microsoft/TokenEconomizer","harnesses":["claude-code","codex","copilot-cli"],"requires":["python3"],"notes":{"codex":"Approve its hooks; they run from your next session."}}"#,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="96" height="96"><rect width="24" height="24" rx="5.5" fill="#0F8A5F"/><g fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" transform="translate(5 5) scale(0.5833)"><circle cx="8" cy="8" r="6"/><path d="M18.09 10.37A6 6 0 1 1 10.34 18"/><path d="M7 6h1v4"/><path d="m16.71 13.88.7.71-2.82 2.82"/></g></svg>"##,
        ),
        (
            "repo-notes",
            r#"{"name":"Repo Notes","description":"Keeps a running notes file per repository and reads it back at session start.","source":"example/repo-notes","harnesses":["claude-code","copilot-cli"],"requires":["definitely-missing-tool"]}"#,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="#7C3AED"/><g fill="#fff"><rect x="7" y="6" width="10" height="12" rx="2"/></g></svg>"##,
        ),
    ];
    for (id, json, icon) in plugins {
        let folder = market.join("plugins").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), json).unwrap();
        std::fs::write(folder.join("icon.svg"), icon).unwrap();
    }
    let entries = crate::marketplace::load_plugins(&market);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|e| e.icon.is_some()));
    let installed = |version: &str| {
        Status::Installed(Installed {
            version: Some(version.into()),
            enabled: true,
        })
    };
    let mut overview = Overview::default();
    overview.status.insert(
        "tokeneconomizer".into(),
        vec![
            (ClaudeCode, installed("0.1.0")),
            (Codex, installed("0.1.0")),
            (CopilotCli, Status::NotInstalled),
        ],
    );
    overview.status.insert(
        "repo-notes".into(),
        vec![
            (ClaudeCode, Status::NotInstalled),
            (CopilotCli, Status::NotInstalled),
        ],
    );
    overview
        .missing
        .insert("repo-notes".into(), vec!["definitely-missing-tool".into()]);
    let hook = |event: &str| PluginHook {
        key: format!("tokeneconomizer@tokeneconomizer:hooks/codex-hooks.json:{event}:0:0"),
        event: event.into(),
        command: r#""${PLUGIN_ROOT:-$CLAUDE_PLUGIN_ROOT}/scripts/te-hook" --host codex"#.into(),
        hash: "sha256:0".into(),
        trusted: false,
    };
    overview.untrusted.insert(
        "tokeneconomizer".into(),
        vec![hook("sessionStart"), hook("postToolUse")],
    );
    (entries, overview)
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/settings-ui-test"]
fn settings_ui_preview() {
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let output = preview_output("settings-ui-test");
    for (width, height) in [(1240., 820.), (760., 480.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = preview_cx(mode);
            let (handle, workspace) = cx.open_workspace((width, height));
            cx.run_until_parked();
            let settings = cx
                .update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        w.hub.update(cx, |h, cx| {
                            if h.providers().len() < 6 {
                                h.save_endpoint(
                                    None,
                                    "OpenRouter",
                                    "https://openrouter.ai/api/v1",
                                    "",
                                    false,
                                    cx,
                                )
                                .unwrap();
                            }
                            h.seed_providers_preview();
                        });
                        let view = cx.new(|cx| {
                            settings_dialog::SettingsDialog::new(
                                w.hub.clone(),
                                w.mcp.clone(),
                                window,
                                cx,
                            )
                        });
                        let dialog = view.clone();
                        window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                            d.w(design::layout_px(settings_dialog::WIDTH))
                                .fit_child(dialog.clone())
                        });
                        view
                    })
                })
                .unwrap();
            let shoot = |cx: &mut HeadlessAppContext, name: &str| {
                cx.frames(handle, 3, Duration::from_millis(250));
                cx.save_shot(
                    handle,
                    output.join(format!("{name}-{appearance}-{width}.png")),
                );
            };
            cx.run_until_parked();
            workspace.update(&mut cx, |w, cx| {
                w.hub.update(cx, |h, _| h.seed_providers_preview())
            });
            shoot(&mut cx, "providers");
            // Adding an endpoint opens its form above the list, from a preset.
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click("add-provider", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.update_window(handle.into(), |_, window, cx| {
                let mut menu = window.within("popup-menu");
                assert_eq!(
                    menu.find(0usize).label(),
                    Some("OpenAI-compatible endpoint")
                );
                menu.click(0usize, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(("preset", 0usize), cx);
                assert!(settings.read(cx).endpoint_form_open());
            })
            .unwrap();
            shoot(&mut cx, "endpoint-form");
            // The small window shows too little of the form to reach Cancel.
            if height > 600. {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("endpoint-cancel", cx);
                    assert!(!settings.read(cx).endpoint_form_open());
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, _, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_harnesses();
                    cx.notify();
                })
            })
            .unwrap();
            shoot(&mut cx, "harnesses");
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("auto mode", window, cx);
                    s.open_first_match(cx);
                });
                assert_eq!(
                    settings.read(cx).section(),
                    crate::settings_dialog::Section::AutoMode
                );
            })
            .unwrap();
            shoot(&mut cx, "auto-mode");
            cx.update_window(handle.into(), |_, window, cx| {
                // A search narrows the sidebar; Enter opens the first match.
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("font", window, cx);
                    s.open_first_match(cx);
                });
                assert_eq!(
                    settings.read(cx).section(),
                    crate::settings_dialog::Section::General
                );
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, "search");
            // Appearance: a preset recolors every window at once; Custom
            // takes a hex color.
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("accent", window, cx);
                    s.open_first_match(cx);
                });
                assert_eq!(
                    settings.read(cx).section(),
                    crate::settings_dialog::Section::Appearance
                );
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, "appearance");
            // The swatches are below the fold in the small window.
            if height > 600. {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("accent-blue", cx);
                    assert_eq!(design::accent(cx).color, 0x0090FF);
                    assert_eq!(
                        design::brand(cx).accent,
                        gpui_kit::Hsla::from(gpui_kit::rgb(0x0090FF))
                    );
                    assert_eq!(
                        gpui_kit::component::ActiveTheme::theme(cx).ring,
                        gpui_kit::Hsla::from(gpui_kit::rgb(0x0090FF))
                    );
                })
                .unwrap();
                shoot(&mut cx, "appearance-blue");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.click("accent-custom", cx);
                    window.render_frame(cx);
                    settings.update(cx, |s, cx| s.preview_accent_hex("6b4eff", window, cx));
                })
                .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(500));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, _, cx| {
                    assert_eq!(design::accent(cx).color, 0x6B4EFF);
                })
                .unwrap();
                shoot(&mut cx, "appearance-custom");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.click("accent-reset", cx);
                    assert_eq!(design::accent(cx).color, design::ACCENT);
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("font", window, cx);
                    s.open_first_match(cx);
                });
            })
            .unwrap();
            // Settings reopens on the section it last showed.
            cx.update_window(handle.into(), |_, window, cx| {
                window.close_dialog(cx);
                let reopened = workspace.update(cx, |w, cx| {
                    cx.new(|cx| {
                        settings_dialog::SettingsDialog::new(
                            w.hub.clone(),
                            w.mcp.clone(),
                            window,
                            cx,
                        )
                    })
                });
                assert_eq!(
                    reopened.read(cx).section(),
                    crate::settings_dialog::Section::General
                );
            })
            .unwrap();
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/mcp-settings-ui-test"]
fn mcp_settings_ui_preview() {
    use crate::mcp::McpCheck;
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    std::fs::create_dir_all(crate::store::data_dir()).unwrap();
    std::fs::write(
        crate::store::data_dir().join("mcp.json"),
        r#"{"servers":[
 {"id":"github","name":"GitHub","kind":"http","url":"https://api.githubcopilot.com/mcp/","oauth":true},
 {"id":"playwright","name":"Playwright","kind":"stdio","command":"npx","args":["-y","@playwright/mcp@latest"]},
 {"id":"postgres","name":"Postgres","kind":"stdio","command":"npx","args":["-y","@modelcontextprotocol/server-postgres","postgresql://localhost/app"]},
 {"id":"context7","name":"Context7","kind":"http","url":"https://mcp.context7.com/mcp"},
 {"id":"linear","name":"Linear","kind":"http","url":"https://mcp.linear.app/mcp","enabled":false}
]}"#,
    )
    .unwrap();
    let tools = |names: &[&str]| {
        McpCheck::Connected(crate::mcp::ServerReport {
            protocol: Some("2025-06-18".into()),
            ..crate::mcp::ServerReport::with_tools(names)
        })
    };
    let offered = |items: &[(&str, &str)]| -> Vec<crate::mcp::Offered> {
        items
            .iter()
            .map(|(name, description)| crate::mcp::Offered {
                name: name.to_string(),
                description: description.to_string(),
            })
            .collect()
    };
    let checks = [
        (
            "playwright",
            tools(&[
                "browser_navigate",
                "browser_click",
                "browser_type",
                "browser_snapshot",
                "browser_take_screenshot",
                "browser_wait_for",
                "browser_tabs",
                "browser_close",
            ]),
        ),
        (
            "postgres",
            McpCheck::Failed(
                "It exited before answering: connection refused (localhost:5432).".into(),
            ),
        ),
        (
            "context7",
            McpCheck::Connected(crate::mcp::ServerReport {
                protocol: Some("2026-07-28".into()),
                modern: true,
                skills: offered(&[
                    (
                        "find-docs",
                        "Looks up current library docs before writing code against them.",
                    ),
                    (
                        "upgrade-guide",
                        "Walks a dependency upgrade through its breaking changes.",
                    ),
                    (
                        "api-examples",
                        "Finds worked examples for an API in its official docs.",
                    ),
                ]),
                prompts: offered(&[("explain-library", "Explains a library from its docs")]),
                tasks: true,
                apps: true,
                ..crate::mcp::ServerReport::with_tools(&["resolve-library-id", "get-library-docs"])
            }),
        ),
    ];
    let output = preview_output("mcp-settings-ui-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace) = cx.open_workspace((1240., 900.));
        cx.run_until_parked();
        workspace.update(&mut cx, |w, cx| {
            w.mcp.update(cx, |m, cx| m.seed_checks_preview(&checks, cx))
        });
        let settings = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let view = cx.new(|cx| {
                        settings_dialog::SettingsDialog::new(
                            w.hub.clone(),
                            w.mcp.clone(),
                            window,
                            cx,
                        )
                    });
                    view.update(cx, |s, cx| s.preview_mcp(false, window, cx));
                    let dialog = view.clone();
                    window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                        d.w(design::layout_px(settings_dialog::WIDTH))
                            .fit_child(dialog.clone())
                    });
                    view
                })
            })
            .unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 3, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shoot(&mut cx, "servers");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("mcp-tab-Skills-context7", cx);
            window.render_frame(cx);
            window.scroll(
                "mcp-tab-Skills-context7",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
                cx,
            );
        })
        .unwrap();
        shoot(&mut cx, "servers-skills");
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "mcp-tab-Skills-context7",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(600.))),
                cx,
            );
            window.render_frame(cx);
            // Postgres failed and GitHub isn't signed in: both need you.
            assert!(window.try_find("mcp-recheck-postgres").is_some());
            assert!(window.try_find("mcp-sign-in-github").is_some());
            window.click("mcp-add", cx);
            window.render_frame(cx);
            window.click("mcp-cancel", cx);
            window.render_frame(cx);
            window.click("mcp-add", cx);
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| s.preview_mcp(true, window, cx));
        })
        .unwrap();
        shoot(&mut cx, "add-server");
        let atlassian = crate::server_card::Found {
            from_card: true,
            title: Some("Atlassian Rovo MCP".into()),
            description: Some(
                "Jira, Confluence and Compass: search, read and update issues and pages.".into(),
            ),
            website: Some("https://support.atlassian.com/rovo/".into()),
            protocol: Some("2026-07-28".into()),
            transport: Some("Streamable HTTP".into()),
            oauth: true,
            headers: Vec::new(),
            skills: true,
            tasks: true,
        };
        let crm = crate::server_card::Found {
            from_card: true,
            title: Some("Example CRM".into()),
            description: None,
            website: None,
            protocol: Some("2026-07-28".into()),
            transport: Some("Streamable HTTP".into()),
            oauth: false,
            headers: vec![crate::server_card::Header {
                name: "X-Api-Key".into(),
                description: None,
                prefix: String::new(),
                required: true,
            }],
            skills: false,
            tasks: false,
        };
        for (name, url, looking, found) in [
            (
                "add-url-looking",
                "https://mcp.example-crm.com/mcp",
                true,
                None,
            ),
            (
                "add-url-found",
                "https://mcp.atlassian.com/v1/mcp",
                false,
                Some(atlassian),
            ),
            (
                "add-url-header",
                "https://mcp.example-crm.com/mcp",
                false,
                Some(crm),
            ),
            (
                "add-url-none",
                "https://tools.internal.acme.dev/mcp",
                false,
                None,
            ),
        ] {
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_mcp_lookup(url, looking, found, window, cx)
                });
            })
            .unwrap();
            shoot(&mut cx, name);
            if name == "add-url-header" {
                // Another URL takes back the untouched row and what the card
                // asked for.
                cx.update_window(handle.into(), |_, window, cx| {
                    let mcp = settings.read(cx).mcp_settings();
                    assert_eq!(
                        mcp.read(cx).form_headers(cx),
                        (
                            vec!["X-Api-Key".to_string()],
                            vec!["X-Api-Key".to_string()],
                            false
                        )
                    );
                    mcp.update(cx, |m, cx| m.type_url("http://localhost:1/mcp", window, cx));
                    assert_eq!(mcp.read(cx).form_headers(cx), (vec![], vec![], false));
                })
                .unwrap();
            }
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/project-settings-ui-test"]
fn project_settings_ui_preview() {
    use crate::agents::{Icon, IconChange};
    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" rx="5" fill="#E8590C"/><circle cx="12" cy="12" r="6" fill="white"/></svg>"##;
    let output = preview_output("project-settings-ui-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().join("data"));
        let (checkout, moved) = (temp.path().join("checkout"), temp.path().join("moved"));
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::create_dir_all(&moved).unwrap();
        let mut project = crate::store::ProjectRecord::new("Girard".into(), checkout.clone());
        project.id = "preview-project".into();
        project.orchestrator_session_id = Some("in-folder".into());
        let mut other = crate::store::ProjectRecord::new("Other".into(), temp.path().join("other"));
        std::fs::create_dir_all(&other.path).unwrap();
        let mut orchestrator =
            crate::store::SessionRecord::new(&other, crate::store::AgentSetup::default());
        orchestrator.role = crate::store::SessionRole::Orchestrator;
        other.orchestrator_session_id = Some(orchestrator.id.clone());
        crate::store::save_session(&orchestrator).unwrap();
        crate::store::save_projects(&[project.clone(), other.clone()]).unwrap();
        // A chat in the folder, one in a folder inside it, and one elsewhere,
        // as a ticket's in its worktree.
        let worktree = temp.path().join("data/worktrees/preview-project/t");
        for (id, cwd) in [
            ("in-folder", checkout.clone()),
            ("in-src", checkout.join("src")),
            ("in-worktree", worktree.clone()),
        ] {
            let mut session =
                crate::store::SessionRecord::new(&project, crate::store::AgentSetup::default());
            session.id = id.into();
            session.title = id.into();
            if id == "in-folder" {
                session.role = crate::store::SessionRole::Orchestrator;
            }
            session.cwd = cwd;
            crate::store::save_session(&session).unwrap();
        }

        let mut cx = preview_cx(mode);
        let (handle, workspace) = cx.open_workspace((1100., 900.));
        let handle: gpui_kit::AnyWindowHandle = handle.into();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 3, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                // An icon shows in the sidebar and survives a restart.
                let icon = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
                w.set_project_icon(&project.id, IconChange::Set(icon), window, cx);
                assert!(w.project_icon(&project.id).is_some_and(|p| p.is_file()));
                assert!(
                    crate::store::project_dir(&project.id)
                        .join("icon.svg")
                        .is_file()
                );

                // Moving to a folder another project uses, or to no folder.
                assert_eq!(
                    w.relocate_refusal(&project.id, &other.path, cx),
                    Some("Another project uses this folder.")
                );
                assert_eq!(
                    w.relocate_refusal(&project.id, &temp.path().join("missing"), cx),
                    Some("Choose a folder.")
                );
                assert_eq!(w.relocate_refusal(&project.id, &moved, cx), None);
                let (old, _) = w.apply_relocation(&project.id, moved.clone(), cx).unwrap();
                assert_eq!(old, checkout);
                assert_eq!(w.project(&project.id).unwrap().path, moved);
                let cwd = |id: &str| w.session_by_id(id, cx).unwrap().read(cx).record.cwd.clone();
                assert_eq!(cwd("in-folder"), moved);
                assert_eq!(cwd("in-src"), moved.join("src"));
                assert_eq!(cwd("in-worktree"), worktree);
                let saved = crate::store::load_projects();
                assert_eq!(
                    saved.iter().find(|p| p.id == project.id).unwrap().path,
                    moved
                );

                w.open_project_settings(project.id.clone(), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "dialog");
        // The icon opens the icon picker under it.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("project-icon", cx);
            window.render_frame(cx);
            assert!(window.find("icon-choose-file").bounds().size.width > px(0.));
        })
        .unwrap();
        shoot(&mut cx, "icon-picker");
        cx.update_window(handle, |_, window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.find("project-icon").bounds().size.width > px(0.));
            assert!(window.find("project-folder-change").bounds().size.width > px(0.));
            window.close_dialog(cx);
            workspace.update(cx, |w, cx| {
                w.set_project_icon(&project.id, IconChange::Remove, window, cx);
                assert_eq!(w.project_icon(&project.id), None);
                w.open_project_settings(project.id.clone(), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "dialog-no-icon");
        cx.update_window(handle, |_, window, cx| {
            window.close_dialog(cx);
            workspace.update(cx, |w, cx| {
                let icon = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
                w.set_project_icon(&project.id, IconChange::Set(icon), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "sidebar");

        // Removing the project removes its icon.
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                // Removing stops each session, which reads its transcript.
                for session in w.project_sessions(&project.id, cx) {
                    session.update(cx, |s, cx| s.ensure_transcript(cx));
                }
                w.remove_project_now(&project.id, false, window, cx)
            })
        })
        .unwrap();
        assert!(!crate::store::project_dir(&project.id).exists());
    }
}

/// The Appearance page picks presets, saves a typed hex color once typing
/// settles (not at each valid step), and resets to the default orange. No renderer, so
/// CI runs it.
#[test]
fn appearance_picks_and_types_an_accent() {
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let mut cx = plain_cx();
    let (handle, workspace) = cx.open_workspace((1240., 820.));
    let settings = cx
        .update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let view = cx.new(|cx| {
                    settings_dialog::SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx)
                });
                view.update(cx, |s, _| s.preview_appearance());
                let dialog = view.clone();
                window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                    d.w(design::layout_px(settings_dialog::WIDTH))
                        .fit_child(dialog.clone())
                });
                view
            })
        })
        .unwrap();
    let frame = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.redraw(handle);
    };
    let accent = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, _, cx| design::accent(cx).color)
            .unwrap()
    };
    let type_hex = |cx: &mut HeadlessAppContext, hex: &str| {
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| s.preview_accent_hex(hex, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
    };
    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-teal", cx)
    })
    .unwrap();
    assert_eq!(accent(&mut cx), 0x12A594);

    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-custom", cx)
    })
    .unwrap();
    frame(&mut cx);
    // A color typed digit by digit applies once typing settles, and only
    // the last one.
    type_hex(&mut cx, "112233");
    assert_eq!(accent(&mut cx), 0x12A594, "waits for typing to settle");
    cx.advance_clock(Duration::from_millis(200));
    type_hex(&mut cx, "6b4eff");
    cx.advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x12A594, "the first color never applied");
    cx.advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x6B4EFF);
    // Half a color waits.
    type_hex(&mut cx, "6b4e");
    cx.advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x6B4EFF);

    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-reset", cx)
    })
    .unwrap();
    assert_eq!(accent(&mut cx), design::ACCENT);
    assert_eq!(
        <design::Accent as crate::store::SettingFile>::load().color,
        design::ACCENT
    );
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/microsoft-365-ui-test"]
fn microsoft_365_settings_ui_preview() {
    use crate::{
        graph::{self, Area, GraphConfig, hub::Account},
        settings_dialog::SettingsDialog,
        store,
    };
    let output = preview_output("microsoft-365-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let app = GraphConfig {
        tenant: "contoso.onmicrosoft.com".into(),
        client_id: "3f2c9a41-7d1e-4b8a-9c55-1e0b6f7a2d90".into(),
        areas: graph::default_areas(),
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((1240., 1000.));
        cx.run_until_parked();
        let page = cx
            .update_window(handle.into(), |_, window, cx| {
                let dialog = workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                });
                let page = dialog.update(cx, |s, _| s.preview_microsoft_365());
                let shown = dialog.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Settings")
                        .w(design::layout_px(crate::settings_dialog::WIDTH))
                        .fit_child(shown.clone())
                });
                page
            })
            .unwrap();
        let hub = cx.update(graph::hub);
        let shot = |name: &str, cx: &mut HeadlessAppContext| {
            cx.frames(handle, 3, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shot("1-intro", &mut cx);
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.preview_step(0);
                cx.notify();
            })
        });
        shot("2-areas", &mut cx);
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.preview_step(2);
                cx.notify();
            })
        });
        shot("3-permissions", &mut cx);
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview(
                    app.clone(),
                    None,
                    None,
                    Some(graph::auth::explain(
                        "Signing in didn't work: consent_required: AADSTS65001: The user or \
administrator has not consented to use the application.",
                    )),
                );
                cx.notify();
            });
            page.update(cx, |p, cx| {
                p.preview_step(3);
                cx.notify();
            });
        });
        shot("4-admin-consent", &mut cx);
        // An app approved mostly for reading, as shared org apps often are: Mail and
        // Files are limited, Calendar and Tasks get no tools.
        let granted = [
            "User.Read",
            "User.ReadBasic.All",
            "Files.Read",
            "Chat.Read",
            "Mail.Read",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview(
                    app.clone(),
                    Some(Account {
                        name: "Jan Dryk".into(),
                        email: "jan@contoso.com".into(),
                    }),
                    Some(granted),
                    None,
                );
                cx.notify();
            });
            page.update(cx, |p, cx| {
                p.preview_done();
                cx.notify();
            });
        });
        shot("5-connected", &mut cx);
        // The connected page's switch turns an area off.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(
                gpui_kit::SharedString::from(format!("m365-on-{:?}", Area::Files)),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert!(!hub.read(cx).config().areas.contains(&Area::Files)));
    }
}
