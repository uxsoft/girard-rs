//! Agents, skills, sandboxes and the effort and agent pickers.

use super::*;
use crate::movable_dialog::FitChildExt as _;

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/effort-ui-test"]
fn effort_ui_preview() {
    use crate::{kanban::Ticket, store, ticket_dialog::TicketDialog};
    use agent_core::HarnessKind;
    use gpui_kit::Styled as _;
    let output = preview_output("effort-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Effort preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (width, height) in [(1240., 820.), (760., 600.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = preview_cx(mode);
            let (handle, workspace, ()) =
                cx.open_workspace_with((width, height), |w, window, cx| {
                    w.hub.update(cx, |h, _| h.seed_effort_preview());
                    let mut record = store::SessionRecord::new(
                        &project,
                        store::AgentSetup {
                            agent: None,
                            harness: HarnessKind::Codex,
                            provider: providers::CHATGPT_ID.into(),
                            model: Some("effort-model".into()),
                            mode: "auto".into(),
                            effort: None,
                        },
                    );
                    record.role = crate::store::SessionRole::Orchestrator;
                    record.title = "Model effort".into();
                    let mut ticket = Ticket::new(
                        &project,
                        "Effort ticket".into(),
                        "Prompt".into(),
                        store::AgentSetup::default(),
                    );
                    ticket.session_id = record.id.clone();
                    ticket.save().unwrap();
                    w.workflow.tickets.push(ticket);
                    let session = w.add_test_session(record, window, cx);
                    w.active = Some(session);
                    w.settings.ui.active_board = None;
                    cx.notify();
                });
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                // The default effort adds nothing to the setup chip.
                assert_eq!(
                    window.find("agent-picker").label(),
                    Some("Codex · Reasoning model")
                );
                window.click("agent-picker", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.save_shot(
                handle,
                output.join(format!("composer-menu-{appearance}-{width}.png")),
            );
            cx.update_window(handle.into(), |_, window, cx| {
                // The pointer may already rest on a row: step to High, then pick it.
                assert_eq!(menu_rows(window, "High").len(), 1);
                for _ in 0..8 {
                    if menu_rows(window, "High")[0].selected() == Some(true) {
                        break;
                    }
                    window.press("up", cx);
                    window.render_frame(cx);
                }
                assert_eq!(menu_rows(window, "High")[0].selected(), Some(true));
                window.press("enter", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    assert_eq!(
                        w.active
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .record
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    let id = &w.active.as_ref().unwrap().read(cx).record.id;
                    assert_eq!(
                        w.workflow
                            .ticket_of_session(id)
                            .unwrap()
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    assert_eq!(
                        crate::kanban::load()
                            .unwrap()
                            .tickets
                            .iter()
                            .find(|t| &t.session_id == id)
                            .unwrap()
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    assert!(w.defaults(cx).effort.is_none());
                });
                window.render_frame(cx);
                assert_eq!(
                    window.find("agent-picker").label(),
                    Some("Codex · Reasoning model · High")
                );
                // The mode switch sets the session's mode; Plan tints the box.
                window.click(("mode", 1usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                workspace.update(cx, |w, cx| {
                    let setup = &w.active.as_ref().unwrap().read(cx).record.setup;
                    let modes = crate::harnesses::modes_for(setup.harness, &[]);
                    assert_eq!(setup.mode, modes[1].id);
                    // Planning a ticket keeps plan mode: the switch is off.
                    w.active.as_ref().unwrap().update(cx, |s, _| {
                        s.record.ticket = Some(crate::session::TicketPhase::Planning)
                    });
                });
                window.render_frame(cx);
                assert_eq!(window.find(("mode", 0usize)).disabled(), Some(true));
                workspace.update(cx, |w, cx| {
                    w.active
                        .as_ref()
                        .unwrap()
                        .update(cx, |s, _| s.record.ticket = None);
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.save_shot(
                handle,
                output.join(format!("composer-{appearance}-{width}.png")),
            );
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let ticket = Ticket::new(
                        &project,
                        "Configure model effort".into(),
                        "Plan and implement this ticket.".into(),
                        store::AgentSetup {
                            agent: None,
                            harness: HarnessKind::Codex,
                            provider: providers::CHATGPT_ID.into(),
                            model: Some("effort-model".into()),
                            mode: "auto".into(),
                            effort: Some("high".into()),
                        },
                    );
                    let view =
                        cx.new(|cx| TicketDialog::new(ticket, false, w.hub.clone(), window, cx));
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog.title("New ticket").w(px(640.)).child(view.clone())
                    });
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("ticket-effort").label(), Some("Effort: High"));
                window.click("ticket-effort", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.save_shot(
                handle,
                output.join(format!("ticket-menu-{appearance}-{width}.png")),
            );
            cx.update_window(handle.into(), |_, window, cx| {
                let mut menu = window.within("popup-menu");
                assert_eq!(menu.find(0usize).label(), Some("Default"));
                menu.click(0usize, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.find("ticket-effort").label(),
                    Some("Effort: Default")
                );
                window.close_dialog(cx);
                workspace.update(cx, |w, cx| {
                    w.apply_model(
                        crate::workspace::ModelKey {
                            provider: providers::CHATGPT_ID.into(),
                            model: "basic-model".into(),
                        },
                        cx,
                    );
                    assert!(
                        w.active
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .record
                            .setup
                            .effort
                            .is_none()
                    );
                });
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                // A model without efforts: the chip's menu has no Effort rows.
                window.click("agent-picker", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(menu_rows(window, "Default").is_empty());
                window.press("escape", cx);
            })
            .unwrap();
            // A ticket dialog dragged taller: the document fills it and the
            // buttons stay at the bottom.
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let ticket = Ticket::new(
                        &project,
                        "Resized ticket".into(),
                        "The document grows with the dialog.".into(),
                        store::AgentSetup {
                            harness: HarnessKind::Codex,
                            mode: "auto".into(),
                            ..Default::default()
                        },
                    );
                    let view =
                        cx.new(|cx| TicketDialog::new(ticket, false, w.hub.clone(), window, cx));
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title("New ticket")
                            .w(px(640.))
                            .h(px(height - 80.))
                            .child(view.clone())
                    });
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.redraw(handle);
            cx.save_shot(
                handle,
                output.join(format!("ticket-tall-{appearance}-{width}.png")),
            );
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/agents-ui-test"]
fn agents_ui_preview() {
    use crate::{agents, settings_dialog::SettingsDialog, skills, store};
    let output = preview_output("agents-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    skills::save("release-notes", "Write release notes", "Do it").unwrap();
    skills::save("triage", "Triage issues", "Do it").unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect x="6" y="6" width="52" height="52" rx="14" fill="#2f6fde"/><circle cx="32" cy="32" r="12" fill="#fff"/></svg>"##;
    let config = agents::AgentConfig {
        name: "Code Reviewer".into(),
        harness: agent_core::HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: "gpt-5".into(),
        effort: Some("high".into()),
        girard_tools: Some(["list_sessions".to_string(), "browser".to_string()].into()),
        mcp_servers: None,
        skills: Some(["triage".to_string()].into()),
        sandbox: None,
    };
    let icon = agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap();
    let id = agents::create(config, Some(icon)).unwrap();
    let plain = agents::AgentConfig {
        name: "Planner".into(),
        harness: agent_core::HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: "opus".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: None,
    };
    agents::create(plain, None).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((900., 900.));
        cx.run_until_parked();
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, _| s.preview_agents());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .fit_child(dialog.clone())
            });
        })
        .unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 4, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("review-agent").label(), Some("Not set"));
            crate::code_review::set(Some(id.clone()), window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("review-agent").label(), Some("Code Reviewer"));
        })
        .unwrap();
        shoot(&mut cx, "agents");
        let edit = gpui_kit::SharedString::from(format!("agent-edit-{id}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
            // The `browser` group its file names isn't a change.
            assert!(!dialog.read(cx).agents().read(cx).has_changes(cx));
            // An access list is one line until it's opened.
            assert!(window.try_find("agent-all-skills").is_none());
            window.click("agent-access-skills", cx);
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "agent-form");
        // A changed agent keeps the editor until it's saved or reverted.
        let agents_view = cx.update(|cx| dialog.read(cx).agents());
        cx.update_window(handle.into(), |_, window, cx| {
            agents_view.update(cx, |a, cx| {
                a.rename("Reviewer", window, cx);
                let other = agents::load().into_iter().find(|a| a.id != id).unwrap().id;
                a.try_select(&other, window, cx);
                assert_eq!(a.selected(), Some(Some(id.clone())));
                assert!(a.form_error().unwrap().contains("Save or revert"));
                a.rename("Code Reviewer", window, cx);
            });
            window.render_frame(cx);
            // Turning skills back to "All" and saving clears that list.
            window.click("agent-all-skills", cx);
            window.render_frame(cx);
            window.click("agent-save", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update(|cx| assert_eq!(agents_view.read(cx).selected(), Some(Some(id.clone()))));
        cx.update_window(handle.into(), |_, window, cx| {
            // A new agent's icon picked and then removed leaves nothing to save.
            agents_view.update(cx, |a, cx| {
                a.try_select_new(window, cx);
                assert_eq!(a.selected(), Some(None));
            });
            let picker = agents_view.read(cx).icon_picker().unwrap();
            let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#FFA500"/></svg>"##;
            let icon = agents::Icon::from_bytes(svg.to_vec()).unwrap();
            picker.update(cx, |p, cx| p.pick(agents::IconChange::Set(icon), window, cx));
            assert!(agents_view.read(cx).has_changes(cx));
            picker.update(cx, |p, cx| p.pick(agents::IconChange::Remove, window, cx));
            assert!(!agents_view.read(cx).has_changes(cx));
            agents_view.update(cx, |a, cx| {
                a.try_select(&id, window, cx);
                assert_eq!(a.selected(), Some(Some(id.clone())));
            });
        })
        .unwrap();
        cx.run_until_parked();
        let saved = agents::load().into_iter().find(|a| a.id == id).unwrap();
        let saved = saved.config.unwrap();
        assert_eq!(saved.skills, None);
        assert_eq!(saved.name, "Code Reviewer");
        assert!(
            saved
                .girard_tools
                .as_ref()
                .unwrap()
                .contains("list_sessions")
        );
        // Restore the fixture for the next appearance.
        let mut restored = saved.clone();
        restored.skills = Some(["triage".to_string()].into());
        agents::update(&id, restored, agents::IconChange::Keep).unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            crate::code_review::set(None, window, cx)
        })
        .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/skills-ui-test"]
fn skills_ui_preview() {
    use crate::{git::git, settings_dialog::SettingsDialog, skills, store};
    let output = preview_output("skills-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    skills::save(
        "release-notes",
        "Write release notes from merged work",
        "Do it",
    )
    .unwrap();
    skills::save("triage", "Triage new issues", "Do it").unwrap();
    let files = std::collections::BTreeMap::from([
        (
            "scripts/changelog.sh".to_string(),
            Some("git log".to_string()),
        ),
        ("template.md".to_string(), Some("# Release".to_string())),
    ]);
    skills::save_files("release-notes", &files).unwrap();
    skills::set_enabled("triage", false).unwrap();
    // A local remote, and the skills folder as a repository with an identity.
    let remote = temp.path().join("skills.git");
    git(
        temp.path(),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ],
    )
    .unwrap();
    std::fs::create_dir_all(skills::dir()).unwrap();
    git(&skills::dir(), &["init", "--initial-branch=main"]).unwrap();
    git(&skills::dir(), &["config", "user.name", "Skills Preview"]).unwrap();
    git(
        &skills::dir(),
        &["config", "user.email", "skills@example.invalid"],
    )
    .unwrap();
    // The conflict chat, listed under Automations.
    let folder = store::ProjectRecord::new("Skills sync".into(), skills::dir());
    let mut chat = store::SessionRecord::new(&folder, store::AgentSetup::default());
    chat.project_id = None;
    chat.role = crate::store::SessionRole::SkillsSync;
    chat.title = "Skills sync".into();
    store::save_session(&chat).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((900., 900.));
        cx.run_until_parked();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 4, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shoot(&mut cx, "sidebar");
        let hub = cx.update(skills::hub);
        if appearance == "light" {
            let url = remote.to_string_lossy().into_owned();
            let task = cx.update(|cx| hub.update(cx, |h, cx| h.connect(url, cx)));
            let mut task = Some(task);
            cx.update(|cx| {
                let task = task.take().unwrap();
                cx.spawn(async move |_| task.await.unwrap()).detach();
            });
        }
        // Git runs on background threads; wait for the sync to settle.
        for _ in 0..200 {
            cx.advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if cx.update(|cx| hub.read(cx).remote().is_some() && !hub.read(cx).syncing()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(cx.update(|cx| hub.read(cx).status().to_string()), "Synced");
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, _| s.preview_skills());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .fit_child(dialog.clone())
            });
        })
        .unwrap();
        shoot(&mut cx, "skills");
        // The first skill opens in the editor. Changes keep it there until
        // they are saved or reverted.
        let skills_view = cx.update(|cx| dialog.read(cx).skills());
        cx.update(|cx| {
            assert_eq!(
                skills_view.read(cx).selected(),
                Some(Some("release-notes".to_string()))
            )
        });
        cx.update_window(handle.into(), |_, window, cx| {
            skills_view.update(cx, |s, cx| {
                s.type_description("Draft release notes from merged pull requests", window, cx);
                s.try_select(Some("triage"), window, cx);
                assert_eq!(s.selected(), Some(Some("release-notes".to_string())));
                assert!(s.form_error().unwrap().contains("Save or revert"));
            });
        })
        .unwrap();
        shoot(&mut cx, "skills-unsaved");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("skill-revert", cx);
            skills_view.update(cx, |s, cx| s.try_select(Some("triage"), window, cx));
            assert_eq!(
                skills_view.read(cx).selected(),
                Some(Some("triage".to_string()))
            );
        })
        .unwrap();
    }
    // The connected folder pushed its skills, supporting files included.
    let check = temp.path().join("check");
    git(
        temp.path(),
        &["clone", remote.to_str().unwrap(), check.to_str().unwrap()],
    )
    .unwrap();
    assert!(check.join("release-notes/scripts/changelog.sh").is_file());
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/agents-ui-test"]
fn agent_composer_preview() {
    use crate::{agents, store};
    use agent_core::HarnessKind;
    let output = preview_output("agents-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Agents preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect x="6" y="6" width="52" height="52" rx="14" fill="#2f6fde"/><circle cx="32" cy="32" r="12" fill="#fff"/></svg>"##;
    let reviewer = agents::create(
        agents::AgentConfig {
            name: "Code Reviewer".into(),
            harness: HarnessKind::Codex,
            provider: providers::CHATGPT_ID.into(),
            model: "effort-model".into(),
            effort: Some("high".into()),
            girard_tools: Some(["list_sessions".to_string()].into()),
            mcp_servers: Some(Default::default()),
            skills: None,
            sandbox: None,
        },
        Some(agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap()),
    )
    .unwrap();
    agents::create(
        agents::AgentConfig {
            name: "Planner".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: None,
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
        },
        None,
    )
    .unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1240., 700.), |w, window, cx| {
            w.hub.update(cx, |h, _| h.seed_effort_preview());
            let mut record = store::SessionRecord::new(
                &project,
                store::AgentSetup {
                    agent: None,
                    harness: HarnessKind::Codex,
                    provider: providers::CHATGPT_ID.into(),
                    model: Some("basic-model".into()),
                    mode: "auto".into(),
                    effort: None,
                },
            );
            record.title = "Review the parser".into();
            let session = w.add_test_session(record, window, cx);
            w.active = Some(session);
            w.settings.ui.active_board = None;
            cx.notify();
        });
        cx.run_until_parked();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 20, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Without an agent, the picker shows the custom model.
            assert_eq!(
                window.find("agent-picker").label(),
                Some("Codex · Basic model")
            );
            // The icon survives the start-up migrations.
            let icon = agents::hub(cx)
                .read(cx)
                .get(&reviewer)
                .unwrap()
                .icon
                .clone();
            assert!(icon.is_some_and(|p| p.is_file()));
            window.click("agent-picker", cx);
            window.render_frame(cx);
            // The agents by name, a separator, then Custom, which opens
            // Provider ▸ Model ▸ Harness.
            window.within("popup-menu").hover(3usize, cx);
            window.render_frame(cx);
            for _ in 0..3 {
                window.press("right", cx);
            }
        })
        .unwrap();
        shoot(&mut cx, "composer-agent-menu");
        cx.update_window(handle.into(), |_, window, cx| {
            // Back to Custom, then up past Planner to the first agent.
            for key in ["left", "left", "left", "up", "up", "enter"] {
                window.press(key, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let setup = w.active.as_ref().unwrap().read(cx).record.setup.clone();
                assert_eq!(setup.agent.as_deref(), Some(reviewer.as_str()));
                assert_eq!(setup.model.as_deref(), Some("effort-model"));
                assert_eq!(setup.effort.as_deref(), Some("high"));
            });
            window.render_frame(cx);
            assert_eq!(
                window.find("agent-picker").label(),
                Some("Code Reviewer · High")
            );
            // The agent locks the effort: the chip's Effort rows are disabled.
            window.click("agent-picker", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(menu_rows(window, "High").len(), 1);
            // The section says why its rows can't be picked.
            assert_eq!(
                menu_rows(window, "Effort · Set by agent “Code Reviewer”").len(),
                1
            );
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        shoot(&mut cx, "composer-agent");
        // A deleted agent stops the session from starting until another is picked.
        cx.update_window(handle.into(), |_, _, cx| {
            agents::change(cx, || agents::delete(&reviewer)).unwrap();
            workspace.update(cx, |w, cx| {
                let session = w.active.clone().unwrap();
                let error = w.spawn_context(&session, cx).err().unwrap();
                assert!(error.contains("no longer exists"), "{error}");
                w.apply_agent(None, cx);
                let error = w.spawn_context(&session, cx).err();
                assert!(!error.is_some_and(|e| e.contains("agent")));
            });
        })
        .unwrap();
        // Restore the fixture for the next appearance.
        let restored = agents::create(
            agents::AgentConfig {
                name: "Code Reviewer".into(),
                harness: HarnessKind::Codex,
                provider: providers::CHATGPT_ID.into(),
                model: "effort-model".into(),
                effort: Some("high".into()),
                girard_tools: Some(["list_sessions".to_string()].into()),
                mcp_servers: Some(Default::default()),
                skills: None,
                sandbox: None,
            },
            Some(agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap()),
        )
        .unwrap();
        assert_eq!(restored, reviewer);
        // The next appearance starts without this run's session.
        store::flush_session_saves();
        std::fs::remove_dir_all(store::data_dir().join("sessions")).ok();
    }
}

#[test]
#[ignore = "requires Vulkan"]
fn started_sessions_switch_to_an_agent_of_another_harness() {
    use crate::{agents, store};
    use agent_core::HarnessKind;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Switch".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let planner = agents::create(
        agents::AgentConfig {
            name: "Planner".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: None,
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
        },
        None,
    )
    .unwrap();
    let mut cx = drawing_cx();
    let (handle, workspace, ()) = cx.open_workspace_with((1000., 700.), |w, window, cx| {
        let mut record = store::SessionRecord::new(
            &project,
            store::AgentSetup {
                harness: HarnessKind::Codex,
                provider: providers::CHATGPT_ID.into(),
                model: Some("basic-model".into()),
                mode: "auto".into(),
                ..Default::default()
            },
        );
        record.harness_session_id = Some("codex-thread".into());
        record.items = crate::transcript::Transcript::from(vec![store::ChatItem::User {
            text: "Hi".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        }]);
        let session = w.add_test_session(record, window, cx);
        w.active = Some(session);
        w.settings.ui.active_board = None;
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, _, cx| {
        workspace.update(cx, |w, cx| {
            w.apply_agent(Some(planner.clone()), cx);
            let r = &w.active.as_ref().unwrap().read(cx).record;
            assert_eq!(r.setup.agent.as_deref(), Some(planner.as_str()));
            assert_eq!(r.setup.harness, HarnessKind::ClaudeCode);
            assert_eq!(r.setup.model.as_deref(), Some("opus"));
            assert!(r.harness_session_id.is_none());
            assert!(r.handoff_pending);
        });
    })
    .unwrap();
    store::flush_session_saves();
}

/// Settings → Agents with agents in sandboxes, and Settings → Sandboxes: a
/// build running with its log, a ready image, the agent form's sandbox
/// picker and the sandbox form with its Dockerfile in the code editor, in
/// both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/container-ui-test"]
fn container_ui_preview() {
    use crate::containers::{
        ContainerRuntime,
        images::{self, ImageInfo, ImageStatus},
        templates,
    };
    use crate::{agents, sandboxes, settings_dialog::SettingsDialog, store};
    let output = preview_output("container-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let node_file = templates::default_dockerfile();
    let vm_file =
        "FROM docker.io/library/node:22-bookworm-slim\nRUN npm install -g @openai/codex\n";
    let node = sandboxes::create(
        sandboxes::SandboxConfig {
            name: "Node tools".into(),
            runtime: ContainerRuntime::Container,
            ..Default::default()
        },
        &node_file,
    )
    .unwrap();
    let vm = sandboxes::create(
        sandboxes::SandboxConfig {
            name: "Isolated VM".into(),
            runtime: ContainerRuntime::MicroVm,
            ..Default::default()
        },
        vm_file,
    )
    .unwrap();
    let agent = |name: &str, harness, sandbox: Option<&str>| agents::AgentConfig {
        name: name.into(),
        harness,
        provider: "claude".into(),
        model: "opus".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: sandbox.map(String::from),
    };
    use agent_core::HarnessKind::{ClaudeCode, Codex};
    let sandboxed = agents::create(agent("Sandboxed", ClaudeCode, Some(&node)), None).unwrap();
    agents::create(agent("Reviewer", Codex, Some(&node)), None).unwrap();
    agents::create(agent("VM worker", Codex, Some(&vm)), None).unwrap();
    agents::create(agent("Local", ClaudeCode, None), None).unwrap();
    let log = "$ podman build --pull=missing -t localhost/girard-sandbox-node-tools:0f3a…\n\
STEP 1/4: FROM docker.io/library/node:22-bookworm-slim\n\
STEP 2/4: RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git\n\
Get:1 http://deb.debian.org/debian bookworm InRelease [151 kB]\n\
Get:2 http://deb.debian.org/debian bookworm/main amd64 Packages [8792 kB]\n\
Fetched 9198 kB in 2s (4120 kB/s)\n\
Setting up git (1:2.39.5-0+deb12u2) ...\n\
STEP 3/4: RUN npm install -g @anthropic-ai/claude-code @openai/codex @github/copilot\n\
added 3 packages in 6s\n";
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::code_editor::init(cx);
            crate::girard_tools::init(cx);
            images::hub(cx).update(cx, |hub, _| {
                hub.preview(
                    &node,
                    &node_file,
                    ImageStatus::Building {
                        started: std::time::Instant::now() - Duration::from_secs(42),
                    },
                    log,
                );
                hub.preview(
                    &vm,
                    vm_file,
                    ImageStatus::Ready(ImageInfo {
                        created: chrono::Local::now().timestamp() - 600,
                        size: 812 * 1024 * 1024,
                    }),
                    "Built.\n",
                );
            });
        });
        let (handle, workspace) = cx.open_workspace((900., 1000.));
        cx.run_until_parked();
        let mut dialog = None;
        cx.update_window(handle.into(), |_, window, cx| {
            let view = workspace.update(cx, |w, cx| {
                cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
            });
            view.update(cx, |s, _| s.preview_agents());
            dialog = Some(view.clone());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(view.clone())
            });
        })
        .unwrap();
        let dialog = dialog.unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 4, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shoot(&mut cx, "agents");
        let edit = gpui_kit::SharedString::from(format!("agent-edit-{sandboxed}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
            window.scroll(
                "agent-icon",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-500.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "agent-isolation");
        let sandboxes = cx
            .update_window(handle.into(), |_, window, cx| {
                let sandboxes = dialog.update(cx, |s, cx| s.preview_sandboxes(cx));
                window.render_frame(cx);
                sandboxes
            })
            .unwrap();
        shoot(&mut cx, "sandboxes");
        let edit = gpui_kit::SharedString::from(format!("sandbox-edit-{node}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-form");
        // The Dockerfile opens in a window of its own; edits there are the
        // form's, and the window goes with the form.
        let open_dockerfile = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("sandbox-fold-dockerfile", cx);
                window.render_frame(cx);
                // A second click while it opens opens no second window.
                window.click("sandbox-fold-dockerfile", cx);
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile_window())
                .expect("Edit… opens the Dockerfile's window")
        };
        let dockerfile = open_dockerfile(&mut cx);
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
        cx.update_window(dockerfile, |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-a", cx);
            window.input("FROM alpine:3.20\nRUN apk add git\n", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile().map(str::to_string))
                .as_deref(),
            Some("FROM alpine:3.20\nRUN apk add git\n")
        );
        cx.frames(dockerfile, 4, Duration::from_millis(250));
        cx.save_shot(
            dockerfile,
            output.join(format!("sandbox-dockerfile-window-{appearance}.png")),
        );
        shoot(&mut cx, "sandbox-form-edited");
        cx.update_window(dockerfile, |_, window, cx| {
            window.click("sandbox-dockerfile-done", cx)
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1, "Done closes it");
        assert_eq!(
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile().map(str::to_string))
                .as_deref(),
            Some("FROM alpine:3.20\nRUN apk add git\n"),
            "the form keeps the edits"
        );
        open_dockerfile(&mut cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("sandbox-cancel", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1, "Cancel closes it");
        // Cancelled while the window opens, the window lands and goes.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
            window.click("sandbox-fold-dockerfile", cx);
            window.render_frame(cx);
            window.click("sandbox-cancel", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx.windows().len()),
            1,
            "a window that opens after Cancel is closed"
        );
        // The form again, as it was saved.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "sandbox-runtime",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-260.))),
                cx,
            );
            window.render_frame(cx);
            // The mounts are one line until they're opened.
            assert!(window.try_find("sandbox-mount-gitconfig").is_none());
            window.click("sandbox-fold-mounts", cx);
            window.render_frame(cx);
            // Open, the mounts run past the bottom of the dialog.
            window.scroll(
                "sandbox-fold-mounts",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-260.))),
                cx,
            );
            window.render_frame(cx);
            // A mount switched off shows what the agent loses.
            window.click("sandbox-mount-gitconfig", cx);
            window.render_frame(cx);
            window.scroll(
                "sandbox-mount-gitconfig",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-200.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-mounts");
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "sandbox-mount-home",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-900.))),
                cx,
            );
            window.render_frame(cx);
            window.click("sandbox-build-log", cx);
            window.render_frame(cx);
            window.scroll(
                "sandbox-build-log",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-900.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-build-log");
    }
}

/// A session's container cards: a failed build with its log and Retry, and
/// a finished one, in both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/container-card-test"]
fn container_card_preview() {
    use crate::session::Session;
    use crate::store::{
        AgentSetup, ChatItem, ContainerPhase, ProjectRecord, SessionRecord, SetupStatus,
    };
    let output = preview_output("container-card-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let handle = cx
            .open_window(size(px(760.), px(620.)), |window, cx| {
                let project = ProjectRecord::new("Test".into(), temp.path().into());
                let mut record = SessionRecord::new(&project, AgentSetup::default());
                let started = chrono::Utc::now() - chrono::Duration::seconds(95);
                record.items.push(ChatItem::ContainerPrep {
                    status: SetupStatus::Done,
                    sandbox: "Node tools".into(),
                    phase: ContainerPhase::Starting,
                    output: "STEP 1/4: FROM docker.io/library/node:22-bookworm-slim\nBuilt localhost/girard-sandbox-node-tools:0f3a.\n".into(),
                    error: None,
                    started_at: started,
                    finished_at: Some(started + chrono::Duration::seconds(48)),
                });
                record.items.push(ChatItem::ContainerPrep {
                    status: SetupStatus::Failed,
                    sandbox: "Node tools".into(),
                    phase: ContainerPhase::Building,
                    output: "STEP 3/4: RUN npm install -g @anthropic-ai/claude-code\nnpm error code E404\nnpm error 404 Not Found - GET https://registry.npmjs.org/@anthropic-ai%2fclaude-cod\n".into(),
                    error: Some("podman build failed with exit code 1".into()),
                    started_at: started + chrono::Duration::seconds(60),
                    finished_at: Some(started + chrono::Duration::seconds(80)),
                });
                let view = cx.new(|cx| Session::new(record, cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(250));
        cx.redraw(handle);
        cx.save_shot(handle, output.join(format!("cards-{appearance}.png")));
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/rename-ui-test"]
fn rename_ui_preview() {
    use crate::canvas::file_explorer::FileExplorer;
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("girard");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    for file in [
        "code_editor.rs",
        "design.rs",
        "ticket_dialog.rs",
        "titled_doc.rs",
    ] {
        std::fs::write(checkout.join("src").join(file), "").unwrap();
    }
    let mut project = crate::store::ProjectRecord::new("Girard".into(), checkout.clone());
    project.id = "preview-project".into();
    crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
    let output = preview_output("rename-ui-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let shoot = |cx: &mut HeadlessAppContext, handle: gpui_kit::AnyWindowHandle, name: &str| {
            cx.frames(handle, 3, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };

        // A project's name in the sidebar.
        let (handle, workspace) = cx.open_workspace((900., 420.));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.rename_project("preview-project".into(), window, cx)
            })
        })
        .unwrap();
        shoot(&mut cx, handle.into(), "project");

        // A file's name in the Files tool, its stem selected.
        struct Host(gpui_kit::Entity<FileExplorer>);
        impl gpui_kit::Render for Host {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                cx: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                use gpui_kit::component::ActiveTheme as _;
                use gpui_kit::{ParentElement as _, Styled as _};
                gpui_kit::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(cx.theme().sidebar)
                    // Cached like the canvas hosts it.
                    .child(
                        self.0
                            .clone()
                            .cached(gpui_kit::StyleRefinement::default().size_full()),
                    )
            }
        }
        let mut explorer = None;
        let handle = cx
            .open_window(size(px(320.), px(260.)), |window, cx| {
                let view = cx.new(|cx| FileExplorer::new(checkout.clone(), cx));
                explorer = Some(view.clone());
                let host = cx.new(|_| Host(view));
                cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
            })
            .unwrap();
        let explorer = explorer.unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            explorer.update(cx, |e, cx| {
                e.preview_rename(&checkout.join("src/ticket_dialog.rs"), window, cx)
            })
        })
        .unwrap();
        shoot(&mut cx, handle.into(), "file");
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/claude-signals-ui-test"]
fn claude_signals_ui_preview() {
    use crate::store::{self, ChatItem, Decision, NoticeKind};
    use serde_json::json;
    let output = preview_output("claude-signals-ui-test");
    let tool = |id: &str, name: &str, input: serde_json::Value, result: &str| ChatItem::Tool {
        id: id.into(),
        name: name.into(),
        input,
        result: Some(result.into()),
        images: Vec::new(),
        is_error: false,
        nested: false,
        edit: None,
    };
    let items = vec![
        ChatItem::User {
            text: "/code-review high, then mock up the settings dialog".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        },
        tool(
            "f1",
            "ReportFindings",
            json!({"findings": [
                {"file": "src/parse.rs", "line": 4, "summary": "The last token is dropped when the input ends without a newline", "failure_scenario": "Parsing `a b` returns only `a`: the loop breaks before pushing the final token.", "category": "correctness", "verdict": "CONFIRMED"},
                {"file": "src/parse.rs", "line": "2-3", "summary": "Tokens are cloned on every iteration", "failure_scenario": "Large inputs allocate twice.", "category": "efficiency"},
                {"file": "src/lexer.rs", "line": 88, "summary": "Unicode identifiers are rejected", "failure_scenario": "`café` fails to lex.", "category": "correctness", "verdict": "PLAUSIBLE"},
                {"file": "src/main.rs", "line": 12, "summary": "Reuse the existing read_config helper", "category": "reuse"}
            ]}),
            "4 findings reported.",
        ),
        tool(
            "a1",
            "Artifact",
            json!({"url": "https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC", "title": "Settings dialog variants", "file_path": "/tmp/design/project/canvas.json"}),
            "Updated the Artifact at https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC (Version 4, version id 1793481562-bd33)",
        ),
        ChatItem::Notice {
            kind: NoticeKind::Warning,
            text: "Retrying the API request (attempt 2 of 10, HTTP 529) in 4s".into(),
            action: None,
        },
        ChatItem::Elicitation {
            request: agent_core::ElicitationRequest {
                request_id: "e1".into(),
                server: "jira".into(),
                message: "Which project should the issue go to?".into(),
                url: None,
                schema: crate::elicitation_card::sample_schema(),
                property_order: vec![
                    "project".into(),
                    "priority".into(),
                    "points".into(),
                    "notify".into(),
                    "labels".into(),
                ],
                title: None,
            },
            content: None,
            decision: Decision::Pending,
        },
        ChatItem::Question {
            request_id: "q1".into(),
            input: json!({"questions": [{
                "question": "Which settings layout should I build?",
                "header": "Layout",
                "multiSelect": false,
                "options": [
                    {"label": "A: Grouped sidebar", "description": "Four labelled groups, the section name as a heading.",
                     "preview": "┌──────────┬────────────────────┐\n│ GENERAL  │ General            │\n│ › Theme  │ Theme   [Dark   ▾] │\n│   Fonts  │ Font    [Inter  ▾] │\n│ AGENTS   │                    │\n│   Models │                    │\n└──────────┴────────────────────┘"},
                    {"label": "B: Tabs", "description": "One row of tabs across the top.",
                     "preview": "[ General | Agents | MCP | Git ]\n─────────────────────────────────\n Theme   [Dark   ▾]\n Font    [Inter  ▾]"},
                    {"label": "C: Single page", "description": "Everything on one scrolling page."}
                ]
            }]}),
            answers: vec![None],
            decision: Decision::Pending,
        },
    ];
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        // Each appearance starts from fresh data, as the first one saves tabs.
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::write(
            temp.path().join("src/parse.rs"),
            "fn parse() {\n    let mut out = Vec::new();\n    for t in tokens {\n        if t.is_end() { break; }\n        out.push(t);\n    }\n}\n",
        )
        .unwrap();
        let project = store::ProjectRecord::new("Signals preview".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let mut cx = preview_cx(mode);
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Review and mock-ups".into();
        record.items = crate::transcript::Transcript::from(items.clone());
        let (handle, workspace, session) =
            cx.open_workspace_with((1400., 1300.), |w, window, cx| {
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
        shot(&mut cx, "chat");

        // The findings open in the canvas, and a finding opens its file.
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| w.show_findings(&session, None, cx))
        })
        .unwrap();
        shot(&mut cx, "findings");
        let tab = cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            w.settings.ui.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap()
        });
        assert_eq!(tab.tool, crate::canvas::CanvasTool::Findings);
        assert!(cx.update(|cx| {
            workspace
                .read(cx)
                .canvas
                .findings_panels
                .contains_key(&tab.id)
        }));
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.open_file_at("src/parse.rs", Some(4), window, cx)
            })
        })
        .unwrap();
        shot(&mut cx, "finding-file");
        let opened = cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            w.settings.ui.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap()
        });
        assert_eq!(opened.tool, crate::canvas::CanvasTool::Editor);
        assert_eq!(opened.path, Some(temp.path().join("src/parse.rs")));
    }
}

/// An agent's create_ticket with files answers once they're copied, off the
/// main thread; edit_ticket then detaches one by name.
#[test]
fn agents_attach_files_to_tickets() {
    use crate::workspace::peer_mcp::PeerReply;
    use crate::{local_server::ToolCall, session::Session, store};
    use futures::FutureExt as _;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    std::fs::create_dir_all(&project.path).unwrap();
    std::fs::write(project.path.join("crash.log"), "panic").unwrap();
    std::fs::write(project.path.join("notes.txt"), "notes").unwrap();
    std::fs::write(temp.path().join("secret.txt"), "key").unwrap();
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = plain_cx();
    let (handle, workspace, caller) = cx.open_workspace_with((1000., 700.), |w, window, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.cwd = project.path.clone();
        let id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        w._subscriptions
            .extend(Workspace::watch_session(&session, window, cx));
        w.sessions.push(session);
        id
    });
    cx.run_until_parked();
    let call = |cx: &mut HeadlessAppContext, call: ToolCall| {
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| w.peer_call(&caller, call, false, cx))
        })
        .unwrap()
    };

    let reply = call(
        &mut cx,
        ToolCall::CreateTicket {
            title: "Crash".into(),
            description: "Fix the crash.".into(),
            attachments: vec!["crash.log".into(), "notes.txt".into(), "crash.log".into()],
        },
    );
    let PeerReply::Later(mut answer) = reply else {
        panic!("files are copied before the call is answered");
    };
    cx.run_until_parked();
    let entry = (&mut answer).now_or_never().unwrap().unwrap();
    let attached = entry["attachments"].as_array().unwrap();
    assert_eq!(attached.len(), 2, "{entry}");
    assert_eq!(attached[0]["name"], "crash.log");
    let notes = std::path::PathBuf::from(attached[1]["path"].as_str().unwrap());
    assert!(notes.exists());

    // Nothing to copy: answered at once.
    let id = entry["id"].as_str().unwrap().to_string();
    let reply = call(
        &mut cx,
        ToolCall::EditTicket {
            id: id.clone(),
            title: None,
            description: None,
            add_attachments: Vec::new(),
            remove_attachments: vec!["notes.txt".into()],
        },
    );
    let PeerReply::Now(Ok(entry)) = reply else {
        panic!("a removal answers at once");
    };
    assert_eq!(entry["attachments"].as_array().unwrap().len(), 1);
    assert!(!notes.exists(), "the detached copy goes");

    // Outside the working directory: refused before anything is copied.
    let reply = call(
        &mut cx,
        ToolCall::EditTicket {
            id,
            title: None,
            description: None,
            add_attachments: vec!["../secret.txt".into()],
            remove_attachments: Vec::new(),
        },
    );
    let PeerReply::Now(Err(error)) = reply else {
        panic!("files outside the working directory are refused");
    };
    assert!(error.contains("outside your working directory"), "{error}");
}
