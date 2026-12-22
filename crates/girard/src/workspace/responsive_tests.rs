//! Every dialog and the main views at the window sizes and zoom levels a
//! person uses, down to the smallest window. The `#[ignore]`d preview writes
//! screenshots under `target/responsive-ui-test/<phase>/`, where `<phase>` is
//! `GIRARD_RESPONSIVE_PHASE` (`current` when unset), and checks that what a
//! dialog is for stays inside the window.

use super::qol_tests::{Fixture, board, long_conversation};
use crate::design::{self, ZoomStep};
use crate::settings_dialog::{Section, nav};
use crate::test_support::{HeadlessExt as _, preview_output};
use gpui_kit::component::{ThemeMode, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Pixels};

/// Window sizes and zoom percents: the default window down to the smallest
/// (`window_state::MIN_SIZE`), then zoomed in at the two smallest.
const SIZES: [(f32, f32, u32); 8] = [
    (1240., 820., 100),
    (1024., 700., 100),
    (900., 600., 100),
    (760., 480., 100),
    (900., 600., 120),
    (760., 480., 120),
    (900., 600., 150),
    (760., 480., 150),
];

const SETTINGS: [(Section, &str); 15] = [
    (Section::Providers, "providers"),
    (Section::Harnesses, "harnesses"),
    (Section::McpServers, "mcp"),
    (Section::Marketplace, "marketplace"),
    (Section::Skills, "skills"),
    (Section::GirardTools, "girard-tools"),
    (Section::Agents, "agents"),
    (Section::Sandboxes, "sandboxes"),
    (Section::General, "general"),
    (Section::Shortcuts, "shortcuts"),
    (Section::Analytics, "analytics"),
    (Section::DiskUsage, "disk-usage"),
    (Section::Appearance, "appearance"),
    (Section::Microsoft365, "microsoft-365"),
    (Section::RemoteAccess, "remote-access"),
];

/// What a shot found wrong: the element ids that end outside the window.
struct Shots {
    dir: std::path::PathBuf,
    problems: Vec<String>,
}

impl Shots {
    /// Saves the window as `<name>-<w>x<h>-<zoom>.png` and notes which of
    /// `must_show` lie outside it. An id starting with `!` must not show.
    fn take(
        &mut self,
        f: &mut Fixture,
        size: (f32, f32, u32),
        name: &str,
        must_show: &[&'static str],
    ) {
        let (width, height, zoom) = size;
        let tag = format!("{name}-{width}x{height}-{zoom}");
        let found: Vec<(String, Option<Bounds<Pixels>>)> = f.window(|window, _| {
            must_show
                .iter()
                .map(|id| {
                    let found = window.try_find(id.trim_start_matches('!'));
                    (id.to_string(), found.map(|e| e.bounds()))
                })
                .collect()
        });
        let viewport = f.window(|window, _| window.viewport_size());
        for (id, bounds) in found {
            if let Some(id) = id.strip_prefix('!') {
                if bounds.is_some() {
                    self.problems.push(format!("{tag}: `{id}` shown"));
                }
                continue;
            }
            match bounds {
                None => self.problems.push(format!("{tag}: `{id}` not shown")),
                Some(b) => {
                    let inside = b.left() >= gpui_kit::px(0.)
                        && b.top() >= gpui_kit::px(0.)
                        && b.right() <= viewport.width + gpui_kit::px(0.5)
                        && b.bottom() <= viewport.height + gpui_kit::px(0.5);
                    if !inside {
                        self.problems
                            .push(format!("{tag}: `{id}` outside the window at {b:?}"));
                    }
                }
            }
        }
        f.window(|_, _| ());
        f.cx.save_shot(f.window, self.dir.join(format!("{tag}.png")));
    }
}

fn close_dialogs(f: &mut Fixture) {
    f.window(|window, cx| window.close_all_dialogs(cx));
}

/// Every dialog and the main views at [`SIZES`].
#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes screenshots under target/responsive-ui-test"]
fn responsive_ui_preview() {
    let phase = std::env::var("GIRARD_RESPONSIVE_PHASE").unwrap_or_else(|_| "current".into());
    let only = std::env::var("GIRARD_RESPONSIVE_ONLY").ok();
    let dir = preview_output("responsive-ui-test").join(phase);
    std::fs::create_dir_all(&dir).unwrap();
    let mut shots = Shots {
        dir,
        problems: Vec::new(),
    };
    let wanted = |name: &str| only.as_deref().is_none_or(|only| name.contains(only));
    for size in SIZES {
        let (width, height, zoom) = size;
        let mut f = Fixture::drawing(ThemeMode::Light, (width, height));
        f.update(|_, window, cx| {
            design::zoom_by(ZoomStep::Reset, window, cx);
            while design::percent() < zoom {
                design::zoom_by(ZoomStep::In, window, cx);
            }
        });
        long_conversation(&mut f, 4);
        let project = f.project.id.clone();

        // The main views.
        if wanted("chat") {
            shots.take(&mut f, size, "chat", &["send"]);
            f.update(|w, _, cx| w.toggle_canvas(cx));
            shots.take(&mut f, size, "chat-canvas", &["send", "canvas-toggle"]);
            f.update(|w, _, cx| w.toggle_canvas(cx));
            f.update(|w, _, cx| w.toggle_sidebar(cx));
            shots.take(&mut f, size, "chat-rail", &["send"]);
            f.update(|w, _, cx| w.toggle_sidebar(cx));
        }

        // Settings, section by section.
        for (section, name) in SETTINGS {
            let name = format!("settings-{name}");
            if !wanted(&name) {
                continue;
            }
            f.update(|w, window, cx| {
                nav::open_at(section, cx);
                w.open_settings(window, cx)
            });
            f.frames_settle();
            // The sections beside the page in a wide window, a dropdown above
            // it in a narrow one.
            let sections = if width >= 1240. && zoom == 100 {
                "!settings-sections"
            } else if width <= 760. {
                "settings-sections"
            } else {
                "settings-content"
            };
            shots.take(&mut f, size, &name, &["settings-content", sections]);
            if section == Section::Providers && sections == "settings-sections" {
                f.window(|window, cx| window.click("settings-sections", cx));
                f.frames_settle();
                shots.take(&mut f, size, "settings-sections-menu", &[]);
                f.press("escape");
            }
            close_dialogs(&mut f);
        }

        // The forms.
        if wanted("ticket") {
            f.update(|w, window, cx| {
                w.edit_ticket_titled(&project, None, String::new(), window, cx)
            });
            shots.take(&mut f, size, "ticket", &["save-ticket", "cancel-ticket"]);
            close_dialogs(&mut f);
        }
        if wanted("automation") {
            f.update(|w, window, cx| w.open_automation_dialog(None, window, cx));
            shots.take(&mut f, size, "automation", &["save-automation"]);
            close_dialogs(&mut f);
        }
        if wanted("worktree-setup") {
            let main = f.project.path.clone();
            f.update(|_, window, cx| {
                use crate::worktree_setup_dialog::WorktreeSetupDialog;
                let config = crate::store::WorktreeConfig {
                    copy: vec![".env*".into(), "/config/local.json".into()],
                    setup: "npm ci\ncp \"$GIRARD_MAIN_PATH/.env\" .".into(),
                    teardown: "docker compose down".into(),
                    ..Default::default()
                };
                let view = cx.new(|cx| WorktreeSetupDialog::new(config, &main, window, cx));
                WorktreeSetupDialog::open(view, window, cx);
            });
            shots.take(&mut f, size, "worktree-setup", &["save-worktree-setup"]);
            close_dialogs(&mut f);
        }
        if wanted("new-project") {
            f.update(|w, window, cx| w.open_new_project_dialog(window, cx));
            f.frames_settle();
            shots.take(&mut f, size, "new-project", &["new-project-create"]);
            close_dialogs(&mut f);
        }
        if wanted("clone") {
            f.update(|w, window, cx| w.open_clone_dialog(window, cx));
            f.frames_settle();
            shots.take(&mut f, size, "clone", &["clone-go"]);
            close_dialogs(&mut f);
        }
        if wanted("project-settings") {
            let id = project.clone();
            f.update(|w, window, cx| w.open_project_settings(id, window, cx));
            f.frames_settle();
            shots.take(&mut f, size, "project-settings", &[]);
            close_dialogs(&mut f);
        }
        if wanted("project-analytics") {
            let id = project.clone();
            f.update(|w, window, cx| w.open_project_analytics(id, window, cx));
            f.frames_settle();
            shots.take(&mut f, size, "project-analytics", &[]);
            close_dialogs(&mut f);
        }
        if wanted("quick-ticket") {
            let id = project.clone();
            f.update(|w, window, cx| w.open_quick_ticket(id, window, cx));
            shots.take(&mut f, size, "quick-ticket", &[]);
            close_dialogs(&mut f);
        }
        if wanted("add-computer") {
            f.update(|w, window, cx| w.open_add_computer(window, cx));
            shots.take(&mut f, size, "add-computer", &["remote-add-connect"]);
            close_dialogs(&mut f);
            // A bad link adds an error banner: Connect still shows.
            f.update(|_, window, cx| {
                let view = crate::remote::client::dialogs::AddComputerDialog::open(window, cx);
                view.update(cx, |d, cx| d.set_link("not a pairing link", window, cx));
            });
            shots.take(&mut f, size, "add-computer-error", &["remote-add-connect"]);
            close_dialogs(&mut f);
        }
        if wanted("confirm") {
            f.update(|_, window, cx| {
                crate::confirm::Confirm::new(
                    "Delete the ticket “Pause the queue after a failed turn”?",
                    "Delete",
                )
                .open(window, cx, |_, _| true);
            });
            shots.take(&mut f, size, "confirm", &[]);
            close_dialogs(&mut f);
        }

        // The board, and the palette over it.
        if wanted("board") || wanted("palette") {
            board(&mut f);
            shots.take(&mut f, size, "board", &[]);
            f.update(|w, window, cx| w.open_palette(false, window, cx));
            shots.take(&mut f, size, "palette", &[]);
            close_dialogs(&mut f);
        }
    }
    let report = shots.problems.join("\n");
    std::fs::write(shots.dir.join("problems.txt"), &report).unwrap();
    assert!(shots.problems.is_empty(), "outside the window:\n{report}");
}

impl Fixture {
    /// Lets dialogs that load or measure themselves settle.
    fn frames_settle(&mut self) {
        self.cx
            .frames(self.window, 3, std::time::Duration::from_millis(250));
    }
}
