//! Every view of the main pane has the same header, and a canvas that says
//! what it belongs to. The preview needs Vulkan, so it is ignored by default
//! and writes screenshots under `target/main-header-test`.

use super::Workspace;
use super::canvas_panel::SHARED_SCOPE;
use super::kanban_ui::resource_meter::{AgentRow, Reading};
use crate::{
    automations::Automation,
    canvas::CanvasTool,
    design, home,
    kanban::{Stage, Ticket},
    remote::client::{self, RemoteTranscript, hosts::PairedHost},
    session::{Session, Status},
    store::{self, ProjectRecord, SessionRecord},
    token_usage::UsageTotal,
};
use gpui_kit::component::ThemeMode;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, px, size};
use remote_protocol::rpc;
use std::{cell::Cell, rc::Rc, sync::Arc};

const TITLE: &str = "Make the middle panel header consistent";

/// What the main pane can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Chat,
    Ticket,
    Automation,
    Board,
    AllBoards,
    Home,
    Remote,
    Empty,
}

impl View {
    const ALL: [Self; 8] = [
        Self::Chat,
        Self::Ticket,
        Self::Automation,
        Self::Board,
        Self::AllBoards,
        Self::Home,
        Self::Remote,
        Self::Empty,
    ];

    /// Whether its canvas is the shared one.
    fn shared(self) -> bool {
        matches!(
            self,
            Self::AllBoards | Self::Home | Self::Remote | Self::Empty
        )
    }

    /// What it has besides the meter and the canvas toggle.
    fn controls(self) -> &'static [&'static str] {
        match self {
            Self::Chat => &[
                "session-project",
                "find-in-conversation",
                "context",
                "launch-dev",
                "reveal",
            ],
            Self::Ticket => &[
                "session-project",
                "find-in-conversation",
                "context",
                "launch-dev",
                "reveal",
                "ticket-strip-next",
            ],
            Self::Automation => &[
                "automation-run",
                "automation-config",
                "find-in-conversation",
                "reveal",
            ],
            Self::Board => &[
                "board-settings",
                "board-worktree-setup",
                "board-sync",
                "board-folder",
            ],
            Self::AllBoards => &["all-boards-home"],
            Self::Home => &["home-refresh"],
            Self::Remote | Self::Empty => &[],
        }
    }
}

/// A workspace with something for every view to show.
struct Girard {
    cx: HeadlessAppContext,
    handle: AnyWindowHandle,
    workspace: Entity<Workspace>,
    project: ProjectRecord,
    ticket: Ticket,
    chat: String,
    run: String,
    _transcript: Entity<RemoteTranscript>,
    _offline: super::OfflineWorkspaces,
    _data: store::TestDataDir,
    temp: tempfile::TempDir,
}

impl Girard {
    fn new(mut cx: HeadlessAppContext, width: f32) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = store::TestDataDir::new(temp.path().join("data"));
        let offline = super::OfflineWorkspaces::new();
        let root = temp.path().join("girard");
        std::fs::create_dir_all(&root).unwrap();
        let project = ProjectRecord::new("girard".into(), root);
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let setup = store::AgentSetup::default();
        let usage = || {
            let mut usage = UsageTotal {
                turns: 12,
                ..Default::default()
            };
            usage.models.add(
                "claude-opus-5-5",
                providers::api_cost::TokenCount {
                    input: 41_000,
                    output: 96_000,
                    cache_read: 4_100_000,
                    ..Default::default()
                },
            );
            usage
        };
        let save = |mut record: SessionRecord, title: &str| {
            record.title = title.into();
            record.usage = Some(usage());
            store::save_session(&record).unwrap();
            record.id
        };
        let mut ticket = Ticket::new(&project, TITLE.into(), "Do it".into(), setup.clone());
        ticket.stage = Stage::InProgress;
        ticket.prepared = true;
        ticket.initial_sent = true;
        ticket.worktree = temp.path().join("worktrees/header");
        std::fs::create_dir_all(&ticket.worktree).unwrap();
        ticket.save().unwrap();
        let mut record = SessionRecord::new(&project, setup.clone());
        record.id = ticket.session_id.clone();
        record.cwd = ticket.worktree.clone();
        save(record, TITLE);
        for title in ["Show the wake-ups", "Sort the palette"] {
            let mut queued = Ticket::new(&project, title.into(), "Do it".into(), setup.clone());
            queued.stage = Stage::Todo;
            queued.save().unwrap();
            let mut record = SessionRecord::new(&project, setup.clone());
            record.id = queued.session_id.clone();
            save(record, title);
        }
        let chat = SessionRecord::new(&project, setup.clone());
        let mut run = SessionRecord::new(&project, setup.clone());
        run.project_id = None;
        run.automation_id = Some("triage".into());
        run.cwd = temp.path().join("triage");
        std::fs::create_dir_all(&run.cwd).unwrap();
        let ids = (chat.id.clone(), run.id.clone());
        let records = [(chat, "Plan the week"), (run, "Triage new issues")];
        let (chat, run) = ids;

        let mut workspace = None;
        let handle = cx
            .open_window(size(px(width), px(420.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    w.settings.sidebar_collapsed = true;
                    w.settings.canvas_open = false;
                    for (mut record, title) in records {
                        record.title = title.into();
                        record.usage = Some(usage());
                        w.sessions.push(cx.new(|cx| Session::new(record, cx)));
                    }
                    let meter = w.header.meter().clone();
                    meter.update(cx, |meter, cx| meter.set_reading(reading(), cx));
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let transcript = cx.update(|cx| {
            client::computers(cx).update(cx, |computers, cx| {
                computers.seed(
                    PairedHost {
                        host_id: "workstation".into(),
                        name: "Workstation".into(),
                        platform: "linux".into(),
                        version: String::new(),
                        relay_url: String::new(),
                        host_noise: [0; 32],
                        host_relay: [0; 32],
                        role: rpc::Role::Full,
                        paired_at: 0,
                        last_seen: None,
                    },
                    rpc::ProjectSummary {
                        id: "website".into(),
                        name: "website".into(),
                        folder: "website".into(),
                    },
                    rpc::SessionSummary {
                        id: "remote".into(),
                        project_id: Some("website".into()),
                        title: "Fix the login redirect".into(),
                        kind: rpc::SessionKind::Chat,
                        status: rpc::SessionStatus::NeedsInput,
                        harness: "claude".into(),
                        model: Some("Opus 5.5".into()),
                        ticket_id: None,
                        updated_at: 0,
                        attention: None,
                    },
                    cx,
                )
            })
        });
        Self {
            cx,
            handle: handle.into(),
            workspace: workspace.unwrap(),
            project,
            ticket,
            chat,
            run,
            _transcript: transcript,
            _offline: offline,
            _data: data,
            temp,
        }
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let out = self
            .cx
            .update_window(self.handle, |_, window, cx| {
                workspace.update(cx, |w, cx| f(w, window, cx))
            })
            .unwrap();
        self.settle();
        out
    }

    fn settle(&mut self) {
        // Twice: the first lays the pane out, and what fits follows from it.
        for _ in 0..2 {
            self.cx.run_until_parked();
            self.cx
                .update_window(self.handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        self.cx.run_until_parked();
    }

    fn session(&mut self, id: &str) {
        self.update(|w, window, cx| {
            let session = w.session_by_id(id, cx).unwrap();
            w.activate(session, window, cx);
        });
    }

    fn show(&mut self, view: View) {
        let project = self.project.id.clone();
        self.update(|w, _, _| w.settings.home.automation_id = None);
        match view {
            View::Chat => self.session(&self.chat.clone()),
            View::Ticket => self.session(&self.ticket.session_id.clone()),
            View::Automation => self.session(&self.run.clone()),
            View::Board => self.update(|w, _, cx| w.open_board(&project, cx)),
            View::AllBoards => self.update(|w, _, cx| w.open_all_boards(cx)),
            View::Home => self.update(|w, _, cx| {
                w.settings.home.automation_id = Some("brief".into());
                if w.automations.read(cx).get("brief").is_none() {
                    let brief = brief_automation();
                    w.automations.update(cx, |a, cx| a.add(brief, cx)).unwrap();
                }
                w.open_home(cx);
            }),
            // After a local chat, which stays active behind it.
            View::Remote => {
                self.session(&self.chat.clone());
                self.update(|w, window, cx| {
                    w.open_remote_session("workstation", "remote", window, cx)
                });
            }
            View::Empty => self.update(|w, _, cx| {
                w.open_home(cx);
                w.settings.home.open = false;
                cx.notify();
            }),
        }
    }

    fn find(&mut self, id: &str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        let id = gpui_kit::SharedString::from(id.to_string());
        self.cx
            .update_window(self.handle, |_, window, _| {
                window.try_find(id).map(|found| found.bounds())
            })
            .unwrap()
    }

    fn label(&mut self, id: &'static str) -> String {
        self.cx
            .update_window(self.handle, |_, window, _| {
                window.find(id).label().unwrap_or_default().to_owned()
            })
            .unwrap()
    }

    fn click(&mut self, id: &'static str) {
        self.cx
            .update_window(self.handle, |_, window, cx| window.click(id, cx))
            .unwrap();
        // Past the canvas's slide.
        for _ in 0..4 {
            self.settle();
            self.cx.advance_clock(std::time::Duration::from_millis(150));
        }
        self.settle();
    }
}

fn brief_automation() -> Automation {
    Automation {
        id: "brief".into(),
        name: "Home brief".into(),
        schedule: home::SCHEDULE.into(),
        instructions: home::INSTRUCTIONS.into(),
        project_id: None,
        session_id: "none".into(),
        enabled: false,
        created_at: chrono::Utc::now(),
        last_run_at: None,
        next_run_at: None,
    }
}

fn reading() -> Reading {
    const GB: u64 = 1 << 30;
    Reading {
        working: 2,
        agents_cpu: Some(12.),
        machine_cpu: Some(38.),
        agents_memory: 3 * GB,
        memory_used: 21 * GB,
        memory_total: 64 * GB,
        rows: vec![AgentRow {
            id: "a".into(),
            title: TITLE.into(),
            detail: "Working · girard · Claude Code".into(),
            working: true,
            cpu: Some(12.),
            memory: 3 * GB,
            cpu_share: 1.,
            memory_share: 1.,
        }],
    }
}

/// Without a renderer, so it runs with the default tests.
fn plain() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(crate::assets::Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    cx
}

/// The window around a main pane `pane` px wide, beside the sidebar's rail.
fn window_for(pane: f32) -> f32 {
    pane + design::SIDEBAR_RAIL
}

#[test]
fn every_view_has_the_meter_and_the_canvas_toggle_in_one_place() {
    let mut girard = Girard::new(plain(), window_for(1240.));
    let mut places = Vec::new();
    for view in View::ALL {
        girard.show(view);
        let middle = px(design::HEADER_HEIGHT / 2.);
        let mut place = |id: &str| {
            let bounds = girard
                .find(id)
                .unwrap_or_else(|| panic!("{view:?} has no {id}"));
            assert!(
                (bounds.center().y - middle).abs() <= px(0.5),
                "{view:?} {id}"
            );
            bounds
        };
        places.push((place("board-resources"), place("canvas-toggle")));
        for id in view.controls() {
            assert!(girard.find(id).is_some(), "{view:?} has no {id}");
        }
    }
    assert!(places.iter().all(|place| *place == places[0]), "{places:?}");
}

/// Nothing a view's header offers is pushed out of it, down to the width
/// the canvas leaves the main pane.
#[test]
fn every_views_controls_fit_a_narrow_pane() {
    for pane in [920., 900., 640., 620., design::MAIN_MIN_WIDTH] {
        let mut girard = Girard::new(plain(), window_for(pane));
        for view in View::ALL {
            girard.show(view);
            let mut ids = vec!["board-resources", "canvas-toggle"];
            ids.extend(view.controls());
            for id in ids {
                let bounds = girard
                    .find(id)
                    .unwrap_or_else(|| panic!("{view:?} has no {id} at {pane}"));
                assert!(
                    bounds.left() >= px(design::SIDEBAR_RAIL)
                        && bounds.right() <= px(window_for(pane)),
                    "{view:?} {id} at {pane}: {bounds:?}"
                );
            }
        }
    }
}

/// The picture alone stands for the project in a narrow pane, with no room
/// kept for its name.
#[test]
fn a_narrow_panes_project_is_only_its_picture() {
    let mut girard = Girard::new(plain(), window_for(design::MAIN_MIN_WIDTH));
    girard.show(View::Chat);
    let crumb = girard.find("session-project").unwrap();
    // Its padding on both sides, and nothing else.
    assert_eq!(crumb.size.width, px(design::ROW_ICON + 2. * 6.));
}

/// A read-only session has no Context button to say its usage, so the
/// toolbar does at every width, whatever the ticket waits for.
#[test]
fn a_read_only_tickets_usage_stays_in_the_toolbar() {
    for pane in [1300., 1000., 700., design::MAIN_MIN_WIDTH] {
        let mut girard = Girard::new(plain(), window_for(pane));
        girard.show(View::Ticket);
        assert!(girard.find("context").is_some(), "{pane}");
        let wide = pane >= 1240.;
        assert_eq!(girard.find("session-usage").is_some(), wide, "{pane}");

        let (session, ticket) = (girard.ticket.session_id.clone(), girard.ticket.id.clone());
        girard.update(|w, _, cx| {
            let session = w.session_by_id(&session, cx).unwrap();
            session.update(cx, |s, cx| {
                s.record.workflow_blocked = true;
                cx.notify();
            });
            cx.notify();
        });
        for error in [None, Some("The merge failed".to_string())] {
            girard.update(|w, _, cx| {
                let ticket = w.workflow.tickets.iter_mut().find(|t| t.id == ticket);
                ticket.unwrap().error = error.clone();
                cx.notify();
            });
            assert!(girard.find("context").is_none(), "{pane}");
            for id in ["session-usage", "ticket-strip-next", "reveal"] {
                let bounds = girard
                    .find(id)
                    .unwrap_or_else(|| panic!("no {id} at {pane} {error:?}"));
                assert!(bounds.right() <= px(window_for(pane)), "{id} at {pane}");
            }
            // The usage gives way to the step, not the other way round.
            if let Some(step) = girard.find("ticket-step") {
                let usage = girard.find("session-usage").unwrap();
                assert!(step.right() <= usage.left(), "{pane}: {step:?} {usage:?}");
                assert!(usage.size.width > px(60.), "{pane}: {usage:?}");
            }
        }
        // One run on another computer has only its usage there.
        girard.update(|w, _, cx| {
            let ticket = w.workflow.tickets.iter_mut().find(|t| t.id == ticket);
            ticket.unwrap().remote = true;
            cx.notify();
        });
        assert!(girard.find("session-usage").is_some(), "{pane}");
        assert!(girard.find("ticket-strip-next").is_none(), "{pane}");
    }
}

/// What only the meter's popover shows redraws the view while it's open, and
/// no longer once another view took the place of the one it opened in.
#[test]
fn the_meters_rows_redraw_only_an_open_popover() {
    let mut girard = Girard::new(plain(), window_for(1240.));
    girard.show(View::Board);
    let meter = girard.update(|w, _, _| w.header.meter().clone());
    let redraws = Rc::new(Cell::new(0));
    let counted = redraws.clone();
    let _watch = girard
        .cx
        .update(|cx| cx.observe(&meter, move |_, _| counted.set(counted.get() + 1)));
    let mut renames = 0;
    let mut rename = |girard: &mut Girard| {
        renames += 1;
        let mut reading = reading();
        reading.rows[0].title = format!("Renamed {renames}").into();
        redraws.set(0);
        girard
            .cx
            .update(|cx| meter.update(cx, |meter, cx| meter.set_reading(reading, cx)));
        girard.settle();
        redraws.get()
    };
    assert_eq!(rename(&mut girard), 0);
    girard.click("board-resources");
    assert!(girard.find("resource-processes").is_some());
    assert_eq!(rename(&mut girard), 1);
    // As a shortcut does, without closing the popover.
    girard.show(View::Chat);
    assert_eq!(rename(&mut girard), 0);
    assert!(girard.find("resource-processes").is_none());
    // And back: it opens as before.
    girard.click("board-resources");
    assert_eq!(rename(&mut girard), 1);
    girard.click("board-resources");
    assert_eq!(rename(&mut girard), 0);
}

#[test]
fn the_toggle_opens_a_canvas_in_every_view() {
    let mut girard = Girard::new(plain(), 1500.);
    for view in View::ALL {
        girard.update(|w, _, cx| {
            w.settings.canvas_open = false;
            cx.notify();
        });
        girard.show(view);
        let scope = girard.update(|w, _, cx| w.canvas_scope(cx));
        assert_eq!(scope == SHARED_SCOPE, view.shared(), "{view:?}");
        // The meter's popover opens the canvas's Processes tab, which the
        // shared canvas doesn't have.
        let processes =
            girard.update(|w, _, cx| w.header.meter().read(cx).processes().map(str::to_owned));
        assert_eq!(processes, (!view.shared()).then_some(scope), "{view:?}");

        girard.click("canvas-toggle");
        let name = match view {
            View::Chat | View::Ticket | View::Board => "girard",
            View::Automation => "Triage new issues",
            _ => "This computer",
        };
        assert_eq!(girard.label("canvas-place"), format!("Canvas of {name}"));
        for tool in CanvasTool::ALL {
            let offered =
                !view.shared() || matches!(tool, CanvasTool::Browser | CanvasTool::Terminal);
            assert_eq!(
                girard
                    .find(&format!("canvas-empty-{}", tool.label()))
                    .is_some(),
                offered,
                "{view:?} {tool:?}"
            );
        }
    }
}

#[test]
fn the_palette_offers_what_the_canvas_has() {
    use crate::palette::{PaletteAction, Target};
    let mut girard = Girard::new(plain(), 1240.);
    for view in [View::Board, View::Home, View::Remote] {
        girard.show(view);
        let tools: Vec<_> = girard.update(|w, _, cx| {
            w.palette_entries(cx)
                .into_iter()
                .filter_map(|entry| match entry.target {
                    Target::Action(PaletteAction::OpenCanvasTool(tool)) => Some(tool),
                    _ => None,
                })
                .collect()
        });
        let expected = if view.shared() { 2 } else { 5 };
        assert_eq!(tools.len(), expected, "{view:?} {tools:?}");
    }
}

#[test]
fn tabs_in_a_tickets_worktree_are_marked() {
    let mut girard = Girard::new(plain(), 1500.);
    girard.show(View::Board);
    let (project, worktree) = (girard.project.path.clone(), girard.ticket.worktree.clone());
    let scope = girard.project.id.clone();
    let ids = girard.update(|w, _, cx| {
        w.settings.canvas_open = true;
        let tabs = w.settings.canvas_tabs.entry(scope.clone()).or_default();
        for path in [project, worktree.join("src")] {
            tabs.add_at(CanvasTool::Files, path);
        }
        tabs.add_browser("about:blank".into(), None, false);
        let tabs = tabs.tabs.clone();
        let tickets: Vec<_> = tabs
            .iter()
            .map(|tab| w.tab_ticket(tab).map(|ticket| ticket.title.clone()))
            .collect();
        assert_eq!(tickets, [None, Some(TITLE.to_string()), None]);
        cx.notify();
        tabs.into_iter().map(|tab| tab.id).collect::<Vec<_>>()
    });
    for (id, marked) in ids.iter().zip([false, true, false]) {
        let mark = girard.find(&format!("canvas-tab-worktree-{id}"));
        assert_eq!(mark.is_some(), marked, "{id}");
    }
}

/// `cargo test -p girard --bin girard main_header_preview -- --ignored`
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/main-header-test"]
fn main_header_preview() {
    let output = design::preview_output("main-header-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        for pane in [1240., 920., 900., 640., design::MAIN_MIN_WIDTH] {
            let mut girard = Girard::new(design::preview_cx(mode), window_for(pane));
            let shoot = |girard: &mut Girard, name: &str| {
                girard.settle();
                girard
                    .cx
                    .capture_screenshot(girard.handle)
                    .unwrap()
                    .save(output.join(format!("{appearance}-{pane}-{name}.png")))
                    .unwrap();
            };
            for view in View::ALL {
                girard.show(view);
                shoot(&mut girard, &format!("{view:?}").to_lowercase());
            }
            let session = girard.ticket.session_id.clone();
            girard.show(View::Board);
            let (project, ticket) = (girard.project.id.clone(), girard.ticket.id.clone());
            girard.update(|w, _, cx| {
                w.projects
                    .iter_mut()
                    .find(|p| p.id == project)
                    .unwrap()
                    .autopilot = true;
                cx.notify();
            });
            for (name, status) in [
                ("working", Status::Working),
                ("stuck", Status::Error),
                // Last, as nothing takes the request back.
                ("waiting", Status::NeedsInput),
            ] {
                girard.update(|w, _, cx| {
                    let session = w.session_by_id(&session, cx).unwrap();
                    session.update(cx, |s, cx| {
                        s.preview_status(Status::Idle);
                        s.preview_status(status);
                        cx.notify();
                    });
                    let ticket = w.workflow.tickets.iter_mut().find(|t| t.id == ticket);
                    ticket.unwrap().error = (name == "stuck").then(|| "The merge failed".into());
                    cx.notify();
                });
                shoot(&mut girard, &format!("autopilot-{name}"));
            }
            girard.show(View::Ticket);
            shoot(&mut girard, "ticket-waiting");
            girard.update(|w, _, cx| {
                let session = w.session_by_id(&session, cx).unwrap();
                session.update(cx, |s, _| s.record.workflow_blocked = true);
                cx.notify();
            });
            shoot(&mut girard, "ticket-read-only");
            girard.show(View::Board);
            girard.update(|w, _, cx| {
                w.workflow.tickets.retain(|t| t.id != ticket);
                cx.notify();
            });
            shoot(&mut girard, "autopilot-none");
        }
        let mut girard = Girard::new(design::preview_cx(mode), 1500.);
        for view in [View::Ticket, View::Chat, View::Home] {
            girard.show(view);
            girard.update(|w, _, cx| {
                w.settings.canvas_open = true;
                cx.notify();
            });
            girard.settle();
            girard
                .cx
                .capture_screenshot(girard.handle)
                .unwrap()
                .save(output.join(format!(
                    "{appearance}-canvas-{}.png",
                    format!("{view:?}").to_lowercase()
                )))
                .unwrap();
        }
        assert!(girard.temp.path().exists());
    }
}
