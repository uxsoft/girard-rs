//! What projects and the app used.

use super::*;
use crate::movable_dialog::FitChildExt as _;

/// A project's Analytics dialog over tickets with stage logs, a chat with
/// a month of turns, and both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/project-analytics-ui-test"]
fn project_analytics_preview() {
    use crate::kanban::{Stage, StageEntry, Ticket};
    use crate::store::{AgentSetup, ChatItem, ProjectRecord, SessionRecord, TurnTiming};
    use crate::token_usage::{TicketSessionUsage, TimeTotal, UsageRole, UsageTotal};
    use chrono::{Duration as Span, Utc};
    use providers::api_cost::{Tally, TokenCount};

    let output = preview_output("project-analytics-ui-test");
    // Prices from a cache file, as no download runs here.
    let prices = tempfile::tempdir().unwrap();
    std::fs::write(
        prices.path().join("api-prices.json"),
        r#"{
            "claude-opus-4-5": {"input_cost_per_token": 5e-06, "output_cost_per_token": 2.5e-05, "cache_read_input_token_cost": 5e-07},
            "claude-sonnet-4-5": {"input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05, "cache_read_input_token_cost": 3e-07},
            "gpt-5": {"input_cost_per_token": 1.25e-06, "output_cost_per_token": 1e-05, "cache_read_input_token_cost": 1.25e-07}
        }"#,
    )
    .unwrap();
    providers::api_cost::set_cache_dir(prices.path().to_path_buf());
    let usage = |models: &[(&str, u64, u64, u64)], llm_ms: u64, tool_ms: u64, waiting_ms: u64| {
        let mut tally = Tally::default();
        for (model, input, output, cache_read) in models {
            tally.add(
                model,
                TokenCount {
                    input: *input,
                    output: *output,
                    cache_read: *cache_read,
                    ..Default::default()
                },
            );
        }
        UsageTotal {
            models: tally,
            turns: 12,
            time: TimeTotal {
                llm_ms,
                tool_ms,
                waiting_ms,
                unsplit_ms: 0,
            },
            ..Default::default()
        }
    };
    let footer = |days_ago: i64, model: &str, input: u64, output: u64| ChatItem::Result {
        is_error: false,
        duration_ms: 200_000,
        num_turns: 1,
        input_tokens: input,
        output_tokens: output,
        cached_tokens: input / 2,
        at: Some(Utc::now() - Span::days(days_ago)),
        model: Some(model.into()),
        harness: None,
        timing: Some(TurnTiming {
            llm_ms: 90_000 + days_ago as u64 * 3_000,
            tool_ms: 60_000,
            waiting_ms: 20_000,
        }),
        files: Vec::new(),
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().join("data"));
        let checkout = temp.path().join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let mut project = ProjectRecord::new("Girard".into(), checkout);
        project.id = "preview-project".into();
        crate::store::save_projects(std::slice::from_ref(&project)).unwrap();

        let now = Utc::now();
        let log = |entries: &[(Stage, i64)]| {
            entries
                .iter()
                .map(|(stage, hours_ago)| StageEntry {
                    stage: *stage,
                    at: now - Span::hours(*hours_ago),
                })
                .collect::<Vec<_>>()
        };
        let tickets = [
            (
                "Add project analytics",
                usage(
                    &[("claude-opus-4-5", 2_400_000, 180_000, 9_000_000)],
                    5_400_000,
                    3_100_000,
                    900_000,
                ),
                Some(usage(
                    &[("gpt-5", 600_000, 40_000, 1_000_000)],
                    1_200_000,
                    600_000,
                    0,
                )),
                log(&[
                    (Stage::Todo, 80),
                    (Stage::Planning, 60),
                    (Stage::InProgress, 58),
                    (Stage::CodeReview, 30),
                    (Stage::Merge, 26),
                    (Stage::Done, 25),
                ]),
            ),
            (
                "Fix sidebar truncation on narrow windows",
                usage(
                    &[("claude-sonnet-4-5", 900_000, 70_000, 3_000_000)],
                    1_800_000,
                    1_500_000,
                    300_000,
                ),
                None,
                log(&[
                    (Stage::Todo, 50),
                    (Stage::InProgress, 20),
                    (Stage::Done, 12),
                ]),
            ),
            (
                "Markdown preview",
                usage(
                    &[("claude-opus-4-5", 1_100_000, 90_000, 4_000_000)],
                    2_600_000,
                    1_900_000,
                    100_000,
                ),
                None,
                Vec::new(),
            ),
        ];
        for (title, work, review, stages) in tickets {
            let mut ticket =
                Ticket::new(&project, title.into(), String::new(), AgentSetup::default());
            ticket.stage = Stage::Done;
            ticket.stages = stages;
            ticket.usage.insert(
                ticket.session_id.clone(),
                TicketSessionUsage {
                    role: UsageRole::Implementation,
                    usage: work,
                },
            );
            if let Some(review) = review {
                ticket.usage.insert(
                    format!("{}-review", ticket.id),
                    TicketSessionUsage {
                        role: UsageRole::Review,
                        usage: review,
                    },
                );
            }
            ticket.save().unwrap();
        }
        let todo = Ticket::new(
            &project,
            "Write docs".into(),
            String::new(),
            AgentSetup::default(),
        );
        todo.save().unwrap();

        let mut chat = SessionRecord::new(&project, AgentSetup::default());
        chat.title = "Orchestrator".into();
        chat.items = crate::transcript::Transcript::from(
            (0..28)
                .filter(|d| d % 3 != 1)
                .map(|d| {
                    let model = if d % 2 == 0 {
                        "claude-opus-4-5"
                    } else {
                        "gpt-5"
                    };
                    footer(d, model, 200_000 + d as u64 * 20_000, 12_000)
                })
                .collect::<Vec<_>>(),
        );
        chat.usage = Some(usage(
            &[
                ("claude-opus-4-5", 1_500_000, 120_000, 2_000_000),
                ("local-qwen", 300_000, 20_000, 0),
            ],
            2_000_000,
            1_000_000,
            400_000,
        ));
        crate::store::save_session(&chat).unwrap();

        let mut cx = preview_cx(mode);
        let (handle, workspace) = cx.open_workspace((1100., 900.));
        let handle: gpui_kit::AnyWindowHandle = handle.into();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 4, Duration::from_millis(500));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        cx.run_until_parked();
        let view = cx
            .update_window(handle, |_, window, cx| {
                let view = workspace.update(cx, |w, cx| {
                    let input = w.project_analytics_input(&project.id, cx).unwrap();
                    assert_eq!(input.tickets.len(), 4);
                    let workspace = cx.entity();
                    cx.new(|cx| {
                        crate::workspace::analytics_dialog::ProjectAnalyticsView::new(
                            &workspace,
                            project.id.clone(),
                            cx,
                        )
                    })
                });
                let dialog = view.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Project analytics")
                        .w(design::layout_px(crate::workspace::analytics_dialog::WIDTH))
                        .fit_child(dialog.clone())
                });
                window.render_frame(cx);
                view
            })
            .unwrap();
        shoot(&mut cx, "top");
        for (name, y, metric) in [
            ("cost", 640., None),
            ("time", 640., Some("analytics-metric-time")),
            ("tokens", 640., Some("analytics-metric-tokens")),
            ("bottom", 5000., None),
        ] {
            cx.update_window(handle, |_, window, cx| {
                view.read(cx).preview_scroll(y);
                window.render_frame(cx);
                if let Some(metric) = metric {
                    window.click(metric, cx);
                }
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, name);
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/settings-analytics-ui-test"]
fn settings_analytics_preview() {
    use crate::archive::{ArchiveEntry, Day, Kind, Role};
    use crate::kanban::{Stage, StageEntry, Ticket};
    use crate::movable_dialog::MovableDialogExt as _;
    use crate::settings_dialog::{self, SettingsDialog};
    use crate::store::{AgentSetup, ChatItem, ProjectRecord, SessionRecord, TurnTiming};
    use crate::token_usage::{TicketSessionUsage, TimeTotal, UsageRole, UsageTotal};
    use chrono::{Duration as Span, Utc};
    use providers::api_cost::{Tally, TokenCount};

    let output = preview_output("settings-analytics-ui-test");
    let prices = tempfile::tempdir().unwrap();
    std::fs::write(
        prices.path().join("api-prices.json"),
        r#"{
            "claude-opus-5-5": {"input_cost_per_token": 5e-06, "output_cost_per_token": 2.5e-05, "cache_read_input_token_cost": 5e-07},
            "gpt-5.5-codex": {"input_cost_per_token": 1.25e-06, "output_cost_per_token": 1e-05, "cache_read_input_token_cost": 1.25e-07}
        }"#,
    )
    .unwrap();
    providers::api_cost::set_cache_dir(prices.path().to_path_buf());
    let usage = |model: &str, input: u64, output: u64| {
        let mut models = Tally::default();
        models.add(
            model,
            TokenCount {
                input,
                output,
                cache_read: input * 4,
                ..Default::default()
            },
        );
        UsageTotal {
            models,
            turns: 9,
            time: TimeTotal {
                llm_ms: input / 2,
                tool_ms: input / 3,
                ..Default::default()
            },
            ..Default::default()
        }
    };
    let footer = |days_ago: i64, model: &str, input: u64| ChatItem::Result {
        is_error: false,
        duration_ms: 120_000,
        num_turns: 1,
        input_tokens: input,
        output_tokens: input / 20,
        cached_tokens: input / 2,
        at: Some(Utc::now() - Span::days(days_ago)),
        model: Some(model.into()),
        harness: None,
        timing: Some(TurnTiming {
            llm_ms: 60_000,
            tool_ms: 40_000,
            waiting_ms: 0,
        }),
        files: Vec::new(),
    };
    let write = |path: &std::path::Path, bytes: usize| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let _data = crate::store::TestDataDir::new(data.clone());
        let mut projects = Vec::new();
        for name in ["girard", "gpui-web"] {
            let checkout = temp.path().join(name);
            std::fs::create_dir_all(&checkout).unwrap();
            let init = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&checkout)
                .status()
                .unwrap();
            assert!(init.success());
            projects.push(ProjectRecord::new(name.into(), checkout));
        }
        crate::store::save_projects(&projects).unwrap();

        let now = Utc::now();
        let tickets = [
            (
                0,
                "Copilot Harness",
                "claude-opus-5-5",
                2_400_000,
                Stage::Done,
            ),
            (
                0,
                "Agent Isolation",
                "claude-opus-5-5",
                1_900_000,
                Stage::Done,
            ),
            (
                0,
                "Reset Orchestrator",
                "gpt-5.5-codex",
                3_100_000,
                Stage::Done,
            ),
            (
                1,
                "CEF browser canvas",
                "gpt-5.5-codex",
                2_000_000,
                Stage::Done,
            ),
            (
                0,
                "SQLite analytics",
                "claude-opus-5-5",
                900_000,
                Stage::InProgress,
            ),
        ];
        for (project, title, model, input, stage) in tickets {
            let mut ticket = Ticket::new(
                &projects[project],
                title.into(),
                String::new(),
                AgentSetup::default(),
            );
            ticket.stage = stage;
            ticket.stages = vec![
                StageEntry {
                    stage: Stage::Todo,
                    at: now - Span::days(3),
                },
                StageEntry {
                    stage,
                    at: now - Span::days(1),
                },
            ];
            ticket.usage.insert(
                ticket.session_id.clone(),
                TicketSessionUsage {
                    role: UsageRole::Implementation,
                    usage: usage(model, input, input / 15),
                },
            );
            if stage != Stage::Done {
                write(&ticket.worktree.join("target").join("debug.bin"), 3_000_000);
            }
            ticket.save().unwrap();
        }
        // A worktree no ticket owns any more.
        write(
            &data
                .join("worktrees")
                .join(&projects[0].id)
                .join(uuid::Uuid::new_v4().to_string())
                .join("node_modules")
                .join("big"),
            1_800_000,
        );
        for (ix, project) in projects.iter().enumerate() {
            let mut chat = SessionRecord::new(project, AgentSetup::default());
            chat.title = "Planning chat".into();
            chat.items = crate::transcript::Transcript::from(
                (0..30i64)
                    .filter(|d| (d + ix as i64) % 7 != 5)
                    .map(|d| {
                        let model = if (d + ix as i64) % 3 == 0 {
                            "gpt-5.5-codex"
                        } else {
                            "claude-opus-5-5"
                        };
                        footer(
                            d,
                            model,
                            (300_000 + (d as u64 * 37 % 11) * 60_000) / (ix as u64 + 1),
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            chat.usage = Some(usage(
                "claude-opus-5-5",
                1_200_000 / (ix as u64 + 1),
                60_000,
            ));
            crate::store::save_session(&chat).unwrap();
            // An old chat for the cleanup.
            let mut old = SessionRecord::new(project, AgentSetup::default());
            old.title = "Old question".into();
            old.updated_at = now - Span::days(60);
            old.usage = Some(usage("gpt-5.5-codex", 200_000, 10_000));
            crate::store::save_session(&old).unwrap();
        }
        // A project removed earlier, which only the archive still has.
        let mut gone = std::collections::BTreeMap::new();
        gone.insert(
            Role::Implementation,
            usage("claude-opus-5-5", 700_000, 40_000),
        );
        crate::archive::upsert(&[ArchiveEntry {
            id: uuid::Uuid::new_v4().to_string(),
            kind: Kind::Ticket,
            project_id: Some(uuid::Uuid::new_v4().to_string()),
            project_name: "dotfiles".into(),
            title: "Zsh prompt".into(),
            created_at: now - Span::days(25),
            finished_at: now - Span::days(20),
            usage: gone,
            days: (20..26)
                .map(|d| Day {
                    day: (chrono::Local::now() - Span::days(d)).date_naive(),
                    model: Some("claude-opus-5-5".into()),
                    tokens: TokenCount {
                        input: 120_000,
                        output: 6_000,
                        ..Default::default()
                    },
                    turns: 3,
                    time: TimeTotal::default(),
                })
                .collect(),
            stage: Some(Stage::Done),
            stages: Vec::new(),
        }])
        .unwrap();

        // A month of timed responses, by provider and model.
        let mut samples = Vec::new();
        let models = [
            ("claude", "Claude", "claude-haiku-5-5", 164., 0.6),
            ("copilot", "GitHub Copilot", "gpt-5-mini", 118., 0.9),
            ("claude", "Claude", "claude-sonnet-5-5", 88., 1.2),
            ("bedrock-dev", "Bedrock", "claude-sonnet-5-5", 74., 1.5),
            ("chatgpt", "ChatGPT", "gpt-5.5-codex", 71., 2.6),
            ("claude", "Claude", "claude-opus-5-5", 62., 1.9),
            ("ollama", "Ollama", "qwen3-coder:30b", 41., 0.4),
        ];
        for d in 0..40i64 {
            for (m, (provider, name, model, speed, wait)) in models.iter().enumerate() {
                // Fewer Bedrock and Ollama runs, and none some days.
                let runs = if m == 3 || m == 6 {
                    (d % 3 == 0) as i64
                } else {
                    3 + (d + m as i64) % 3
                };
                for r in 0..runs {
                    let wobble = ((d * 7 + m as i64 * 3 + r * 5) % 11) as f64 / 10. - 0.5;
                    // Sonnet via Claude slowed for a few days.
                    let dip = if m == 2 && (8..12).contains(&d) {
                        0.7
                    } else {
                        1.
                    };
                    let tok_s = speed * dip * (1. + wobble * 0.3);
                    let writing_ms = 4_000 + (r as u64 * 700);
                    let at = now - Span::days(d) - Span::minutes(r * 37);
                    samples.push(crate::speed::SpeedSample {
                        at,
                        day: crate::speed::SpeedSample::local_day(at),
                        provider: provider.to_string(),
                        provider_name: name.to_string(),
                        model: model.to_string(),
                        harness: if *provider == "copilot" {
                            agent_core::HarnessKind::CopilotCli
                        } else if *provider == "chatgpt" {
                            agent_core::HarnessKind::Codex
                        } else {
                            agent_core::HarnessKind::ClaudeCode
                        },
                        output_tokens: (tok_s * writing_ms as f64 / 1000.) as u64,
                        writing_ms,
                        first_token_ms: Some((wait * 1000. * (1. + wobble * 0.4)) as u64),
                        per_turn: *provider == "copilot",
                    });
                }
            }
        }
        crate::speed::record(&samples).unwrap();

        let mut cx = preview_cx(mode);
        for (width, height) in [(1240., 820.), (760., 600.)] {
            let (handle, workspace) = cx.open_workspace((width, height));
            let handle: gpui_kit::AnyWindowHandle = handle.into();
            cx.run_until_parked();
            let settings = cx
                .update_window(handle, |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        let weak = cx.entity().downgrade();
                        let view = cx.new(|cx| {
                            SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx)
                                .with_workspace(weak)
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
                cx.frames(handle, 4, Duration::from_millis(1_500));
                cx.save_shot(
                    handle,
                    output.join(format!("{name}-{appearance}-{width}.png")),
                );
            };
            settings.update(&mut cx, |s, cx| {
                s.preview_section(crate::settings_dialog::Section::Analytics, cx)
            });
            shoot(&mut cx, "analytics");
            let (analytics, _) = settings.read_with(&cx, |s, _| s.preview_tabs());
            let names: Vec<(String, bool)> = analytics.clone().unwrap().read_with(&cx, |a, _| {
                a.counted()
                    .unwrap()
                    .projects
                    .iter()
                    .map(|p| (p.key.name.clone(), p.key.removed))
                    .collect()
            });
            assert!(names.contains(&("dotfiles".to_string(), true)), "{names:?}");
            assert!(names.contains(&("girard".to_string(), false)), "{names:?}");

            let analytics = analytics.unwrap();
            analytics.update(&mut cx, |a, cx| a.show_speed(true, cx));
            shoot(&mut cx, "speed");
            let (rows, status) = analytics.read_with(&cx, |a, _| {
                let m = a.measured().unwrap();
                (
                    m.models
                        .iter()
                        .map(|m| (m.provider.clone(), m.model.clone()))
                        .collect::<Vec<_>>(),
                    a.status().unwrap(),
                )
            });
            assert_eq!(rows.len(), 7, "{rows:?}");
            assert_eq!(rows[0].1, "claude-haiku-5-5", "{rows:?}");
            assert!(
                rows.contains(&("bedrock-dev".into(), "claude-sonnet-5-5".into())),
                "{rows:?}"
            );
            assert!(status.contains("tok/s median"), "{status}");
            analytics.update(&mut cx, |a, cx| a.show_speed(false, cx));

            settings.update(&mut cx, |s, cx| {
                s.preview_section(crate::settings_dialog::Section::DiskUsage, cx)
            });
            shoot(&mut cx, "disk");
            let (_, disk) = settings.read_with(&cx, |s, _| s.preview_tabs());
            let (done, orphans) = disk.unwrap().read_with(&cx, |d, _| {
                let r = d.report().unwrap();
                (
                    r.projects
                        .iter()
                        .map(|p| p.done_tickets.len())
                        .sum::<usize>(),
                    r.projects
                        .iter()
                        .map(|p| p.orphan_worktrees.len())
                        .sum::<usize>(),
                )
            });
            assert_eq!((done, orphans), (4, 1));

            // A Done ticket goes in one click: no confirmation, its usage
            // archived first.
            if width > 1000. {
                let id = cx
                    .update_window(handle, |_, window, cx| {
                        window.close_dialog(cx);
                        workspace.update(cx, |w, cx| {
                            let id = w
                                .workflow
                                .tickets
                                .iter()
                                .find(|t| t.title == "Agent Isolation")
                                .unwrap()
                                .id
                                .clone();
                            w.delete_ticket(&id, window, cx);
                            id
                        })
                    })
                    .unwrap();
                cx.run_until_parked();
                cx.update_window(handle, |_, window, cx| {
                    assert!(!window.has_active_dialog(cx));
                    let w = workspace.read(cx);
                    let left = w.workflow.ticket(&id);
                    assert!(left.is_none(), "{:?}", left.and_then(|t| t.error.clone()));
                })
                .unwrap();
                assert!(crate::archive::contains(&id).unwrap());
                assert!(!data.join("tickets").join(format!("{id}.json")).exists());
            }
            cx.update_window(handle, |_, window, _| window.remove_window())
                .unwrap();
        }
    }
}
