// Release builds on Windows are GUI apps: no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_bundle;
mod assets;
mod assistant_settings;
mod assistants;
mod attachments;
mod canvas;
mod chat;
mod clone_dialog;
mod commands;
mod context_panel;
mod crash;
mod design;
mod git;
mod github;
mod harnesses;
mod http;
mod image_viewer;
mod kanban;
mod launch;
mod markdown;
mod mcp;
mod mcp_card;
mod mcp_oauth;
mod mcp_probe;
mod mcp_settings;
mod movable_dialog;
mod peers;
mod plan_text;
mod provider_hub;
mod question_card;
mod runtime;
mod search_tool;
mod send_button;
mod session;
mod settings_dialog;
mod shell_env;
mod shortcuts;
mod skill_settings;
mod skills;
mod store;
mod ticket_dialog;
mod usage_panel;
mod wakeups;
mod wisp_tools;
mod workspace;

use gpui_kit::component::input;
use gpui_kit::*;

actions!(
    wisp,
    [
        Quit,
        OpenSettings,
        NewTicket,
        OpenKanban,
        ToggleSidebar,
        ToggleCanvas,
        FindInConversation,
        FindNext,
        FindPrevious
    ]
);

/// Quits the app.
pub(crate) const QUIT_KEY: &str = "cmd-q";
/// Opens the settings dialog.
pub(crate) const OPEN_SETTINGS_KEY: &str = "cmd-,";

/// Opens the new-ticket dialog on the Kanban board; shown on its button.
pub(crate) const NEW_TICKET_KEY: &str = "secondary-n";
/// Opens the Kanban board of the conversation's project.
pub(crate) const OPEN_KANBAN_KEY: &str = "secondary-k";

/// Collapses the sidebar to its icon rail and back (Cmd+B on macOS, Ctrl+B elsewhere).
pub(crate) const TOGGLE_SIDEBAR_KEY: &str = "secondary-b";
/// Shows or hides the canvas (Cmd+Shift+B on macOS, Ctrl+Shift+B elsewhere).
pub(crate) const TOGGLE_CANVAS_KEY: &str = "secondary-shift-b";

/// Opens the search box over the conversation (Cmd+F on macOS, Ctrl+F elsewhere).
pub(crate) const FIND_KEY: &str = "secondary-f";
/// Moves to the next or previous match while the search box is open.
pub(crate) const FIND_NEXT_KEY: &str = "secondary-g";
pub(crate) const FIND_PREVIOUS_KEY: &str = "secondary-shift-g";

/// Matches the macOS bundle id and the Linux `.desktop` file, through which
/// Wayland and X11 desktops find the app's icon.
const APP_ID: &str = "dev.uxsoft.Wisp";

/// The window icon; only X11 takes one from the app.
fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    let png = include_bytes!("../resources/icon-256.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .inspect_err(|err| tracing::warn!("window icon: {err}"))
        .ok()
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
}

fn app_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Wisp".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Wisp", Quit),
            ],
            disabled: false,
        },
        // macOS adds Start Dictation… and Emoji & Symbols to the menu titled
        // exactly "Edit"; without it the dictation shortcut does nothing.
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            ],
            disabled: false,
        },
    ]
}

fn main() {
    // Chromium's renderer, GPU and utility processes run this executable
    // too. In Wisp's own process this takes fds 3 and 4 for the canvas
    // browser's DevTools pipe, before anything else opens files.
    if let Some(code) = gpui_web::handle_subprocess(true) {
        std::process::exit(code);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,wisp=debug".into()),
        )
        .init();
    // Before any other thread exists: these may replace the process and
    // change its environment.
    app_bundle::ensure();
    shell_env::load_login_env();
    crash::install();
    // Start the IO runtime before any window exists.
    runtime::rt();
    providers::api_cost::set_cache_dir(store::data_dir());
    secrets::set_file_dir(store::data_dir().join("secrets"));

    gpui_kit::application()
        .with_assets(assets::Assets)
        .with_http_client(std::sync::Arc::new(http::ReqwestHttpClient::new()))
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            design::init(cx);
            wisp_tools::init(cx);
            search_tool::init(cx);
            skills::init(cx);
            canvas::terminal::font::init(cx);

            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new(QUIT_KEY, Quit, None),
                KeyBinding::new(OPEN_SETTINGS_KEY, OpenSettings, None),
                // Cmd+N on macOS, Ctrl+N elsewhere; only acts on a visible board.
                KeyBinding::new(NEW_TICKET_KEY, NewTicket, None),
                // Cmd+K on macOS, Ctrl+K elsewhere; only acts in a project conversation.
                KeyBinding::new(OPEN_KANBAN_KEY, OpenKanban, None),
                KeyBinding::new(TOGGLE_SIDEBAR_KEY, ToggleSidebar, None),
                KeyBinding::new(TOGGLE_CANVAS_KEY, ToggleCanvas, None),
                KeyBinding::new(FIND_KEY, FindInConversation, None),
                KeyBinding::new(FIND_NEXT_KEY, FindNext, None),
                KeyBinding::new(FIND_PREVIOUS_KEY, FindPrevious, None),
            ]);
            // After the app's keys: a context-free binding ties with the
            // terminal's context, and the later binding wins.
            canvas::terminal::init(
                cx,
                &[
                    TOGGLE_SIDEBAR_KEY,
                    FIND_KEY,
                    FIND_NEXT_KEY,
                    OPEN_KANBAN_KEY,
                    NEW_TICKET_KEY,
                ],
            );
            canvas::browser::init(cx);
            canvas::browser::remove_old_files();
            canvas::browser::hub::remove_forgotten_profiles();
            gpui_web::init(
                gpui_web::RuntimeOptions {
                    root_cache_dir: canvas::browser::cef_dir(),
                    download_dir: dirs::download_dir(),
                    remote_debugging: if cfg!(unix) {
                        gpui_web::RemoteDebugging::Pipe
                    } else {
                        gpui_web::RemoteDebugging::Port
                    },
                    log_level: gpui_web::LogLevel::Warning,
                    log_file: Some(canvas::browser::cef_dir().join("chromium.log")),
                    user_agent_product: Some(format!("Wisp/{}", env!("CARGO_PKG_VERSION"))),
                    subprocess_path: None,
                },
                cx,
            );
            cx.set_menus(app_menus());
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1240.), px(820.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Wisp".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(760.), px(480.))),
                app_id: Some(APP_ID.into()),
                icon: window_icon(),
                // Transparent where the canvas browser's pages show through
                // from under the window.
                window_background: gpui_web::window_background(),
                ..Default::default()
            };
            match gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| workspace::Workspace::new(window, cx))
            }) {
                Ok((window, workspace)) => {
                    // gpui-component's root paints the theme background over
                    // the whole window; the workspace's HoleBackground paints
                    // it instead, around the pages.
                    if let Some(root) = window.downcast::<gpui_kit::base::Root>() {
                        root.update(cx, |root, _, _| {
                            root.style().background = Some(gpui_kit::transparent_black().into());
                        })
                        .ok();
                    }
                    window
                        .update(cx, |_, window, _| design::follow_system_appearance(window))
                        .ok();
                    // Dev-only: open settings (at tab N) on launch, for scripted UI checks.
                    if std::env::var_os("WISP_DEV_SETTINGS").is_some() {
                        window
                            .update(cx, |_, window, cx| {
                                workspace.update(cx, |w, cx| w.open_settings(window, cx))
                            })
                            .ok();
                    }
                    let workspace = workspace.downgrade();
                    cx.on_action({
                        let workspace = workspace.clone();
                        move |_: &NewTicket, cx| {
                            let workspace = workspace.clone();
                            window
                                .update(cx, |_, window, cx| {
                                    workspace.update(cx, |w, cx| w.new_ticket(window, cx)).ok();
                                })
                                .ok();
                        }
                    });
                    cx.on_action({
                        let workspace = workspace.clone();
                        move |_: &OpenKanban, cx| {
                            let workspace = workspace.clone();
                            window
                                .update(cx, |_, window, cx| {
                                    workspace
                                        .update(cx, |w, cx| w.open_active_kanban(window, cx))
                                        .ok();
                                })
                                .ok();
                        }
                    });
                    cx.on_action({
                        let workspace = workspace.clone();
                        move |_: &ToggleSidebar, cx| {
                            workspace.update(cx, |w, cx| w.toggle_sidebar(cx)).ok();
                        }
                    });
                    workspace::register_find_actions(window, workspace.clone(), cx);
                    cx.on_action({
                        let workspace = workspace.clone();
                        move |_: &ToggleCanvas, cx| {
                            workspace.update(cx, |w, cx| w.toggle_canvas(cx)).ok();
                        }
                    });
                    cx.on_action(move |_: &OpenSettings, cx| {
                        let workspace = workspace.clone();
                        window
                            .update(cx, |_, window, cx| {
                                workspace
                                    .update(cx, |w, cx| w.open_settings(window, cx))
                                    .ok();
                            })
                            .ok();
                    });
                }
                Err(err) => {
                    tracing::error!("failed to open window: {err:#}");
                    cx.quit();
                }
            }
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::{MenuItem, app_menus};

    #[test]
    fn app_menus_include_edit_menu() {
        let menus = app_menus();
        let edit = menus
            .iter()
            .find(|menu| menu.name.as_ref() == "Edit")
            .expect("macOS only offers dictation in a menu titled \"Edit\"");
        let names: Vec<&str> = edit
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        assert!(
            names.contains(&"Copy") && names.contains(&"Paste"),
            "{names:?}"
        );
    }
}
