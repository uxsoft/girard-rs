// Release builds on Windows are GUI apps: no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_picker;
mod agent_settings;
mod agents;
mod allow_list;
mod allowed_rules;
mod app_analytics;
mod app_badge;
mod app_bundle;
mod archive;
mod assets;
mod attachments;
mod auto_mode;
mod auto_mode_settings;
mod automation_dialog;
mod automations;
mod canvas;
mod chat;
mod clone_dialog;
mod code_editor;
mod code_review;
mod commands;
mod computer_use;
mod confirm;
mod containers;
mod context_panel;
mod crash;
mod design;
mod disk_usage;
mod edit_diff;
mod elicitation_card;
mod file_index;
mod file_ref;
mod form;
mod form_dialog;
mod girard_tools;
mod git;
mod git_sync;
mod github;
mod graph;
mod graph_card;
mod graph_settings;
mod harness_picker;
mod harnesses;
mod home;
mod http;
mod hub;
mod icon_picker;
mod image_viewer;
mod inline_name;
mod kanban;
mod launch;
mod local_server;
mod log_file;
mod log_repeat;
mod markdown;
mod marketplace;
mod marketplace_settings;
mod mcp;
mod mcp_card;
use mcp_client::oauth as mcp_oauth;
mod mcp_probe;
mod mcp_settings;
mod memory_watch;
mod model_picker;
mod motion;
mod movable_dialog;
mod new_project_dialog;
mod notices;
mod notifications;
mod office;
mod ollama_models;
mod palette;
mod perf;
mod pinned_models;
mod plan_text;
mod plugins;
mod power;
mod processes;
mod project_analytics;
mod project_create;
mod provider_hub;
mod question_card;
mod relocation;
mod remote;
mod review_card;
mod rich_copy;
mod run_marker;
mod runtime;
mod sandbox_settings;
mod sandboxes;
mod search_tool;
mod send_button;
mod server_card;
mod session;
mod settings_dialog;
mod shell_env;
mod shortcuts;
mod side_chat;
mod skill_install;
mod skill_settings;
mod skills;
mod speed;
mod stall_watch;
mod stderr_log;
mod store;
mod subagents;
mod text;
mod ticket_dialog;
mod titled_doc;
mod todos;
mod token_usage;
mod transcript;
mod usage_panel;
mod wakeups;
mod window_state;
mod workspace;
mod worktree_setup_dialog;

#[cfg(test)]
use workspace::test_support;

use gpui_kit::component::input;
use gpui_kit::*;

actions!(
    girard,
    [
        Quit,
        OpenSettings,
        OpenCommandPalette,
        OpenFile,
        NewTicket,
        OpenKanban,
        MoveTicketToNextStage,
        ToggleCodeReview,
        ToggleSidebar,
        ToggleCanvas,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        CloseCanvasTab,
        FindInConversation,
        FindNext,
        FindPrevious,
        NextSession,
        PreviousSession,
        FocusComposer,
        NextWaiting,
        OpenHome,
        OpenAllBoards,
        OpenSession1,
        OpenSession2,
        OpenSession3,
        OpenSession4,
        OpenSession5,
        OpenSession6,
        OpenSession7,
        OpenSession8,
        OpenSession9
    ]
);

/// Parses a key in `Keystroke::parse` syntax, `secondary-` included, which
/// GPUI resolves only for a given OS: Cmd on macOS, Ctrl elsewhere.
pub(crate) fn keystroke(
    key: &str,
    os: OperatingSystem,
) -> Result<Keystroke, InvalidKeystrokeError> {
    Keystroke::parse_with_os(key, os)
}

/// Binds `keys` as `KeyBinding::new` does, without the keyboard layout's
/// mapping, with `secondary-` spelled for the app's OS (`KeyBinding::new`
/// rejects it).
pub(crate) fn key_binding<A: Action>(
    cx: &App,
    keys: &str,
    action: A,
    context: Option<&str>,
) -> KeyBinding {
    let os = cx.platform_info().os;
    for key in keys.split_whitespace() {
        keystroke(key, os).unwrap_or_else(|e| panic!("{keys}: {e}"));
    }
    if let Some(c) = context {
        KeyBindingContextPredicate::parse(c).unwrap_or_else(|e| panic!("{keys} in {c}: {e}"));
    }
    KeyBinding::new(spelled_for(keys, os), action, context)
}

/// `keys` with `secondary-` spelled as `os` has it, kept for the life of
/// the app, as `KeyBinding::new` needs: there are only so many bindings.
fn spelled_for(keys: &str, os: OperatingSystem) -> &'static str {
    use std::{collections::HashMap, sync::Mutex};
    static SPELLED: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let secondary = if os == OperatingSystem::Mac {
        "cmd"
    } else {
        "ctrl"
    };
    let spelled = keys
        .split_whitespace()
        .map(|key| {
            let mut parts: Vec<&str> = key.split('-').collect();
            let last = parts.len() - 1;
            for part in &mut parts[..last] {
                if part.eq_ignore_ascii_case("secondary") {
                    *part = secondary;
                }
            }
            parts.join("-")
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut cache = SPELLED.lock().unwrap();
    cache
        .get_or_insert_with(HashMap::new)
        .entry(spelled)
        .or_insert_with_key(|s| Box::leak(s.clone().into_boxed_str()))
}

/// Quits the app.
pub(crate) const QUIT_KEY: &str = "cmd-q";
/// Opens the settings dialog.
pub(crate) const OPEN_SETTINGS_KEY: &str = "cmd-,";

/// Opens the quick ticket bar, from anywhere.
pub(crate) const NEW_TICKET_KEY: &str = "secondary-n";
/// Opens the Kanban board of the conversation's project (Cmd+Shift+K on
/// macOS, Ctrl+Shift+K elsewhere).
pub(crate) const OPEN_KANBAN_KEY: &str = "secondary-shift-k";
/// Moves the conversation's ticket to its next stage (Cmd+Shift+Enter on
/// macOS, Ctrl+Shift+Enter elsewhere).
pub(crate) const MOVE_TICKET_KEY: &str = "secondary-shift-enter";
/// Flips between a ticket's conversation and its code review's (Cmd+Shift+R
/// on macOS, Ctrl+Shift+R elsewhere).
pub(crate) const CODE_REVIEW_KEY: &str = "secondary-shift-r";
/// Opens the command palette (Cmd+K on macOS, Ctrl+K elsewhere).
pub(crate) const COMMAND_PALETTE_KEY: &str = "secondary-k";
/// Opens it to find a file (Cmd+P on macOS, Ctrl+P elsewhere).
pub(crate) const OPEN_FILE_KEY: &str = "secondary-p";

/// Collapses the sidebar to its icon rail and back (Cmd+B on macOS, Ctrl+B elsewhere).
pub(crate) const TOGGLE_SIDEBAR_KEY: &str = "secondary-b";
/// Shows or hides the canvas (Cmd+Shift+B on macOS, Ctrl+Shift+B elsewhere).
pub(crate) const TOGGLE_CANVAS_KEY: &str = "secondary-shift-b";

/// Interface zoom. A focused terminal or web page doesn't keep these.
pub(crate) const ZOOM_IN_KEY: &str = "secondary-=";
pub(crate) const ZOOM_OUT_KEY: &str = "secondary--";
pub(crate) const RESET_ZOOM_KEY: &str = "secondary-0";
/// Closes the canvas's current tab, or the canvas once it has none, while
/// focus is in it (Cmd+W on macOS, Ctrl+W elsewhere).
pub(crate) const CLOSE_CANVAS_TAB_KEY: &str = "secondary-w";

/// Opens the search box over the conversation (Cmd+F on macOS, Ctrl+F elsewhere).
pub(crate) const FIND_KEY: &str = "secondary-f";
/// Moves to the next or previous match while the search box is open.
pub(crate) const FIND_NEXT_KEY: &str = "secondary-g";
pub(crate) const FIND_PREVIOUS_KEY: &str = "secondary-shift-g";

/// Move up and down the sidebar's sessions (Cmd+Shift+[ / ] on macOS,
/// Ctrl+Shift+[ / ] elsewhere), wrapping around.
pub(crate) const PREVIOUS_SESSION_KEY: &str = "secondary-{";
pub(crate) const NEXT_SESSION_KEY: &str = "secondary-}";
/// The same, for keyboards where brackets need another modifier.
pub(crate) const PREVIOUS_SESSION_ALT_KEY: &str = "secondary-alt-up";
pub(crate) const NEXT_SESSION_ALT_KEY: &str = "secondary-alt-down";
/// Opens Home (Cmd+1 on macOS, Ctrl+1 elsewhere).
pub(crate) const OPEN_HOME_KEY: &str = "secondary-1";
/// Opens All Boards (Cmd+2 on macOS, Ctrl+2 elsewhere).
pub(crate) const OPEN_ALL_BOARDS_KEY: &str = "secondary-2";
/// Opens the sidebar's first to ninth session: Cmd+Alt+1 to 9 on macOS,
/// Alt+1 to 9 elsewhere, as browsers pick tabs there. Not Ctrl+Alt: Windows
/// reports AltGr as Ctrl+Alt, and AltGr+digit types `{`, `[` and more.
pub(crate) const OPEN_SESSION_KEYS: [&str; 9] = if cfg!(target_os = "macos") {
    [
        "cmd-alt-1",
        "cmd-alt-2",
        "cmd-alt-3",
        "cmd-alt-4",
        "cmd-alt-5",
        "cmd-alt-6",
        "cmd-alt-7",
        "cmd-alt-8",
        "cmd-alt-9",
    ]
} else {
    [
        "alt-1", "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8", "alt-9",
    ]
};
/// Puts the cursor in the message box.
pub(crate) const FOCUS_COMPOSER_KEY: &str = "secondary-j";

/// Goes to the next conversation waiting for you, then the next finished one.
pub(crate) const NEXT_WAITING_KEY: &str = "secondary-shift-j";

/// Matches the macOS bundle id and the Linux `.desktop` file, through which
/// Wayland and X11 desktops find the app's icon.
pub(crate) const APP_ID: &str = "dev.uxsoft.Girard";

/// The window icon; only X11 takes one from the app, so it is decoded only
/// there.
pub(crate) fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    // X11 when no Wayland display is named and an X11 one is, as GPUI picks.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let x11 = {
        let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        !set("WAYLAND_DISPLAY") && set("DISPLAY")
    };
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    let x11 = false;
    if !x11 {
        return None;
    }
    let png = include_bytes!("../resources/icon-256.png");
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .inspect_err(|err| tracing::warn!("window icon: {err}"))
        .ok()
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
}

fn app_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "Girard".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Girard", Quit),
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
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Actual Size", ResetZoom),
                MenuItem::action("Zoom In", ZoomIn),
                MenuItem::action("Zoom Out", ZoomOut),
            ],
            disabled: false,
        },
        Menu {
            name: "Go".into(),
            items: vec![
                MenuItem::action("Home", OpenHome),
                MenuItem::action("All Boards", OpenAllBoards),
                MenuItem::separator(),
                MenuItem::action("Command Palette…", OpenCommandPalette),
                MenuItem::action("Go to File…", OpenFile),
                MenuItem::separator(),
                MenuItem::action("Next Session", NextSession),
                MenuItem::action("Previous Session", PreviousSession),
                MenuItem::action("Next Waiting or Finished", NextWaiting),
                MenuItem::separator(),
                MenuItem::action("Message Box", FocusComposer),
            ],
            disabled: false,
        },
    ]
}

/// Runs `run` on the workspace in `window` whenever action `A` is dispatched.
fn on_workspace_action<A: Action + Clone>(
    window: AnyWindowHandle,
    workspace: &WeakEntity<workspace::Workspace>,
    cx: &mut App,
    run: impl Fn(&mut workspace::Workspace, &A, &mut Window, &mut Context<workspace::Workspace>)
    + 'static,
) {
    let workspace = workspace.clone();
    let run = std::rc::Rc::new(run);
    cx.on_action(move |action: &A, cx| {
        let (workspace, run, action) = (workspace.clone(), run.clone(), action.clone());
        // Actions reach app listeners while their window is still being
        // updated, so it is updated again once dispatch is over.
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, cx| {
                    workspace
                        .update(cx, |w, cx| run(w, &action, window, cx))
                        .ok();
                })
                .ok();
        });
    });
}

/// The app's Ctrl chords a focused terminal lets through to its program
/// outside macOS: shells and TUIs use them. Not [`CLOSE_CANVAS_TAB_KEY`]: it
/// closes a terminal's tab like any other, asking first when a program runs
/// in it.
pub(crate) const TERMINAL_APP_KEYS: &[&str] = &[
    TOGGLE_SIDEBAR_KEY,
    FIND_KEY,
    FIND_NEXT_KEY,
    COMMAND_PALETTE_KEY,
    OPEN_FILE_KEY,
    NEW_TICKET_KEY,
    FOCUS_COMPOSER_KEY,
    MOVE_TICKET_KEY,
    CODE_REVIEW_KEY,
];

/// The app's own shortcuts, outside session navigation.
pub(crate) fn app_bindings(cx: &App) -> Vec<KeyBinding> {
    vec![
        crate::key_binding(cx, QUIT_KEY, Quit, None),
        crate::key_binding(cx, OPEN_SETTINGS_KEY, OpenSettings, None),
        crate::key_binding(cx, NEW_TICKET_KEY, NewTicket, None),
        // Only acts in a project conversation.
        crate::key_binding(cx, OPEN_KANBAN_KEY, OpenKanban, None),
        // Only acts in a ticket's conversation; the terminal and web pages
        // keep it (`TERMINAL_APP_KEYS`, `canvas::browser::init`).
        crate::key_binding(cx, MOVE_TICKET_KEY, MoveTicketToNextStage, None),
        // Only acts in a ticket's or its code review's conversation; the
        // terminal and web pages keep it too.
        crate::key_binding(cx, CODE_REVIEW_KEY, ToggleCodeReview, None),
        crate::key_binding(cx, COMMAND_PALETTE_KEY, OpenCommandPalette, None),
        crate::key_binding(cx, OPEN_FILE_KEY, OpenFile, None),
        crate::key_binding(cx, TOGGLE_SIDEBAR_KEY, ToggleSidebar, None),
        crate::key_binding(cx, TOGGLE_CANVAS_KEY, ToggleCanvas, None),
        crate::key_binding(cx, ZOOM_IN_KEY, ZoomIn, None),
        // Where + has a key of its own, and where it is Shift with =.
        crate::key_binding(cx, "secondary-+", ZoomIn, None),
        crate::key_binding(cx, "secondary-shift-=", ZoomIn, None),
        crate::key_binding(cx, ZOOM_OUT_KEY, ZoomOut, None),
        crate::key_binding(cx, RESET_ZOOM_KEY, ResetZoom, None),
        crate::key_binding(
            cx,
            CLOSE_CANVAS_TAB_KEY,
            CloseCanvasTab,
            Some(canvas::CONTEXT),
        ),
        crate::key_binding(cx, FIND_KEY, FindInConversation, None),
        crate::key_binding(cx, FIND_NEXT_KEY, FindNext, None),
        crate::key_binding(cx, FIND_PREVIOUS_KEY, FindPrevious, None),
    ]
}

fn navigation_bindings(cx: &App) -> Vec<KeyBinding> {
    vec![
        crate::key_binding(cx, PREVIOUS_SESSION_KEY, PreviousSession, None),
        crate::key_binding(cx, NEXT_SESSION_KEY, NextSession, None),
        crate::key_binding(cx, PREVIOUS_SESSION_ALT_KEY, PreviousSession, None),
        crate::key_binding(cx, NEXT_SESSION_ALT_KEY, NextSession, None),
        crate::key_binding(cx, FOCUS_COMPOSER_KEY, FocusComposer, None),
        crate::key_binding(cx, NEXT_WAITING_KEY, NextWaiting, None),
        crate::key_binding(cx, OPEN_HOME_KEY, OpenHome, None),
        crate::key_binding(cx, OPEN_ALL_BOARDS_KEY, OpenAllBoards, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[0], OpenSession1, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[1], OpenSession2, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[2], OpenSession3, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[3], OpenSession4, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[4], OpenSession5, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[5], OpenSession6, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[6], OpenSession7, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[7], OpenSession8, None),
        crate::key_binding(cx, OPEN_SESSION_KEYS[8], OpenSession9, None),
    ]
}

/// Opening and closing the command palette.
pub(crate) fn register_palette_action(
    window: AnyWindowHandle,
    workspace: &WeakEntity<workspace::Workspace>,
    cx: &mut App,
) {
    on_workspace_action(
        window,
        workspace,
        cx,
        |w, _: &OpenCommandPalette, window, cx| w.toggle_palette(window, cx),
    );
    on_workspace_action(window, workspace, cx, |w, _: &OpenFile, window, cx| {
        w.quick_open(window, cx)
    });
}

/// Who is asked before Girard quits: the main window's workspace.
struct AsksBeforeQuit(AnyWindowHandle, WeakEntity<workspace::Workspace>);

impl Global for AsksBeforeQuit {}

/// Makes [`Quit`] work from the start: it goes through the workspace once
/// there is one, and quits at once when there is none or it can't be reached.
pub(crate) fn register_quit(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| {
        // As in [`on_workspace_action`].
        cx.defer(|cx| {
            if !request_quit(cx) {
                cx.quit();
            }
        });
    });
}

/// Has the workspace quit, or ask first; false when it can't be reached.
pub(crate) fn request_quit(cx: &mut App) -> bool {
    let Some((window, workspace)) = cx
        .try_global::<AsksBeforeQuit>()
        .map(|asks| (asks.0, asks.1.clone()))
    else {
        return false;
    };
    window
        .update(cx, |_, window, cx| {
            workspace
                .update(cx, |w, cx| w.request_quit(window, cx))
                .is_ok()
        })
        .unwrap_or(false)
}

/// Whom quitting asks, the board, a new ticket, moving a ticket on, the settings dialog,
/// and the sidebar and canvas.
pub(crate) fn register_workspace_actions(
    window: AnyWindowHandle,
    workspace: &WeakEntity<workspace::Workspace>,
    cx: &mut App,
) {
    cx.set_global(AsksBeforeQuit(window, workspace.clone()));
    on_workspace_action(window, workspace, cx, |w, _: &NewTicket, window, cx| {
        w.new_ticket(window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &OpenKanban, window, cx| {
        w.open_active_kanban(window, cx)
    });
    on_workspace_action(
        window,
        workspace,
        cx,
        |w, _: &MoveTicketToNextStage, window, cx| w.move_active_ticket_to_next_stage(window, cx),
    );
    on_workspace_action(
        window,
        workspace,
        cx,
        |w, _: &ToggleCodeReview, window, cx| w.toggle_code_review(window, cx),
    );
    on_workspace_action(window, workspace, cx, |w, _: &OpenSettings, window, cx| {
        w.open_settings(window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &ToggleSidebar, _, cx| {
        w.toggle_sidebar(cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &ToggleCanvas, _, cx| {
        w.toggle_canvas(cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &ZoomIn, window, cx| {
        w.zoom(design::ZoomStep::In, window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &ZoomOut, window, cx| {
        w.zoom(design::ZoomStep::Out, window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &ResetZoom, window, cx| {
        w.zoom(design::ZoomStep::Reset, window, cx)
    });
}

/// A clicked desktop notification brings its conversation up.
pub(crate) fn register_notification_clicks(
    window: AnyWindowHandle,
    workspace: WeakEntity<workspace::Workspace>,
    cx: &mut App,
) {
    notifications::on_click(cx, move |tag, cx| {
        let (workspace, tag) = (workspace.clone(), tag.to_string());
        cx.defer(move |cx| {
            window
                .update(cx, |_, window, cx| {
                    workspace
                        .update(cx, |w, cx| {
                            // A marketplace skill's update; otherwise a session.
                            if tag.starts_with(skill_install::NOTIFICATION_TAG) {
                                w.open_marketplace_skills(window, cx)
                            } else {
                                w.open_notified(&tag, window, cx)
                            }
                        })
                        .ok();
                })
                .ok();
        });
    });
}

/// Moving between sessions and to the composer.
fn register_navigation_actions(
    window: AnyWindowHandle,
    workspace: &WeakEntity<workspace::Workspace>,
    cx: &mut App,
) {
    on_workspace_action(window, workspace, cx, |w, _: &NextSession, window, cx| {
        w.step_session(1, window, cx)
    });
    on_workspace_action(
        window,
        workspace,
        cx,
        |w, _: &PreviousSession, window, cx| w.step_session(-1, window, cx),
    );
    on_workspace_action(window, workspace, cx, |w, _: &FocusComposer, window, cx| {
        w.focus_composer(window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &NextWaiting, window, cx| {
        w.next_waiting(window, cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &OpenHome, _, cx| {
        w.open_home(cx)
    });
    on_workspace_action(window, workspace, cx, |w, _: &OpenAllBoards, _, cx| {
        w.open_all_boards(cx)
    });

    macro_rules! open_session {
        ($($action:ident => $ix:literal),*) => {$(
            on_workspace_action(window, workspace, cx, |w, _: &$action, window, cx| {
                w.open_nth_session($ix, window, cx)
            });
        )*};
    }
    open_session!(
        OpenSession1 => 0, OpenSession2 => 1, OpenSession3 => 2,
        OpenSession4 => 3, OpenSession5 => 4, OpenSession6 => 5,
        OpenSession7 => 6, OpenSession8 => 7, OpenSession9 => 8
    );
}

fn main() {
    let t0 = std::time::Instant::now();
    // Chromium's renderer, GPU and utility processes run this executable
    // too. In Girard's own process this takes fds 3 and 4 for the canvas
    // browser's DevTools pipe, before anything else opens files.
    if let Some(code) = gpui_web::handle_subprocess(true) {
        std::process::exit(code);
    }
    let stderr_kept = stderr_log::capture();
    init_tracing(!stderr_kept);
    perf::init(t0);
    perf::mark("tracing_ready");
    // Before any other thread exists: these may replace the process and
    // change its environment.
    app_bundle::ensure();
    shell_env::load_login_env();
    perf::mark("login_env");
    // Agents start in systemd scopes of their own; find out early whether
    // that works, so no spawn waits for it.
    agent_core::process_tree::warm_up();
    crash::install();
    crash::install_native();
    run_marker::mark_running();
    // Start the IO runtime before any window exists.
    runtime::rt();
    memory_watch::start();
    providers::api_cost::set_cache_dir(store::data_dir());
    secrets::set_file_dir(store::data_dir().join("secrets"));

    gpui_kit::application()
        .with_assets(assets::Assets)
        .with_http_client(std::sync::Arc::new(http::ReqwestHttpClient::new()))
        .run(|cx: &mut App| {
            perf::mark("run_cb");
            stall_watch::start(cx);
            gpui_kit::init(cx);
            design::init(cx);
            girard_tools::init(cx);
            search_tool::init(cx);
            skills::init(cx);
            skill_install::init(cx);
            graph::init(cx);
            sandboxes::init(cx);
            agents::init(cx);
            code_editor::init(cx);
            containers::images::init(cx);
            containers::sessions::init(cx);
            canvas::terminal::font::init(cx);
            notifications::init(cx);
            computer_use::indicator::init(cx);
            code_review::init(cx);
            pinned_models::init(cx);
            remote::init(cx);
            perf::mark("gpui_init");

            register_quit(cx);
            cx.bind_keys(app_bindings(cx));
            cx.bind_keys(navigation_bindings(cx));
            // After the app's keys: a context-free binding ties with the
            // terminal's context, and the later binding wins.
            canvas::terminal::init(cx, TERMINAL_APP_KEYS);
            canvas::browser::init(cx);
            canvas::browser::hub::remove_forgotten_profiles();
            shell_env::refresh_in_background();
            launch::find_editors();
            keep_previous_chromium_log();
            gpui_web::init(
                gpui_web::RuntimeOptions {
                    root_cache_dir: canvas::browser::cef_dir(),
                    download_dir: dirs::download_dir(),
                    remote_debugging: canvas::browser::remote_debugging(),
                    log_level: gpui_web::LogLevel::Warning,
                    log_file: Some(canvas::browser::cef_dir().join("chromium.log")),
                    // Chrome's own user agent: sites look for it.
                    user_agent_product: None,
                    // Corporate networks route by DNS (Zscaler), and behind
                    // them public services can resolve to local addresses.
                    system_dns: true,
                    allow_local_network: true,
                    subprocess_path: None,
                },
                cx,
            );
            cx.set_menus(app_menus());
            // Windows such as a sandbox's Dockerfile don't keep Girard
            // running once its main window is gone.
            let main_window = std::rc::Rc::new(std::cell::Cell::new(None));
            cx.on_window_closed({
                let main_window = main_window.clone();
                move |cx, closed| {
                    if cx.windows().is_empty() || main_window.get() == Some(closed) {
                        crash::mark_quitting();
                        cx.quit();
                    }
                }
            })
            .detach();

            let (window_bounds, display_id) = window_state::restored(cx);
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                titlebar: Some(TitlebarOptions {
                    title: Some("Girard".into()),
                    ..Default::default()
                }),
                window_min_size: Some(window_state::MIN_SIZE),
                app_id: Some(APP_ID.into()),
                icon: window_icon(),
                // Transparent where the canvas browser's pages show through
                // from under the window.
                window_background: gpui_web::window_background(),
                ..Default::default()
            };
            perf::mark("window_open");
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                // As soon as GPUI's connection is reachable, before the window
                // gets input and the browser engine's start can block the main
                // thread: COSMIC drops a client that leaves its events unread.
                // Until a window exists the compositor sends next to nothing.
                gpui_web::keep_reading_display(window);
                cx.new(|cx| workspace::Workspace::new(window, cx))
            });
            // The window opens asynchronously; the rest waits for it.
            cx.spawn(async move |cx| match opened.await {
                Ok((window, workspace)) => cx.update(|cx| {
                    main_window.set(Some(window.window_id()));
                    // Closing the main window quits with it still open, so
                    // the workspace's quit work (saving sessions, closing
                    // the browser, marking the quit expected) still runs.
                    let quitting = workspace.downgrade();
                    window
                        .update(cx, |_, window, cx| {
                            window_state::follow(window, cx);
                            window.on_window_should_close(cx, move |window, cx| {
                                if quitting
                                    .update(cx, |w, cx| w.request_quit(window, cx))
                                    .is_err()
                                {
                                    cx.quit();
                                }
                                false
                            });
                        })
                        .ok();
                    if perf::enabled() {
                        // The second frame starts once the first is shown.
                        window
                            .update(cx, |_, window, _| {
                                window.on_next_frame(|window, _| {
                                    perf::mark("first_frame_begin");
                                    window.on_next_frame(|_, _| {
                                        perf::mark("first_frame_presented");
                                        perf::report_startup();
                                    });
                                });
                            })
                            .ok();
                    }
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
                    if std::env::var_os("GIRARD_DEV_SETTINGS").is_some() {
                        window
                            .update(cx, |_, window, cx| {
                                workspace.update(cx, |w, cx| w.open_settings(window, cx))
                            })
                            .ok();
                    }
                    let workspace = workspace.downgrade();
                    workspace::register_find_actions(window, workspace.clone(), cx);
                    register_navigation_actions(window, &workspace, cx);
                    register_palette_action(window, &workspace, cx);
                    register_workspace_actions(window, &workspace, cx);
                    register_notification_clicks(window, workspace, cx);
                }),
                Err(err) => cx.update(|cx| {
                    tracing::error!("failed to open window: {err:#}");
                    crash::mark_quitting();
                    cx.quit();
                }),
            })
            .detach();
            cx.activate(true);
        });
}

/// Moves the last run's `chromium.log` to `chromium.previous.log` before
/// Chromium starts a new one, so the `FATAL`/`CHECK` lines of a run that
/// crashed outlive the restart. Not while another Girard runs: the log is
/// its live one, and the kept copy may be a crashed run's.
fn keep_previous_chromium_log() {
    if run_marker::others_running() {
        return;
    }
    let dir = canvas::browser::cef_dir();
    let log = dir.join("chromium.log");
    if log.exists()
        && let Err(err) = std::fs::rename(&log, dir.join("chromium.previous.log"))
    {
        tracing::warn!("keep the previous chromium.log: {err}");
    }
}

/// Logs to stderr and to [`log_file::path`]. Debug logs can hold the
/// conversation (CLIs' stderr, say), so the file keeps them only when
/// `RUST_LOG` asks for them. Warnings from every target are always kept, so a
/// narrow `RUST_LOG` can't hide what GPUI or the browser engine reports.
/// `to_stderr` unless [`stderr_log`] keeps stderr in a file: nobody would
/// see it there, and the log file has it already.
fn init_tracing(to_stderr: bool) {
    use tracing_subscriber::{
        EnvFilter, Layer as _, layer::SubscriberExt as _, util::SubscriberInitExt as _,
    };
    let filter = |default: &str| {
        log_directives(std::env::var("RUST_LOG").ok().as_deref(), default)
            .parse::<EnvFilter>()
            .unwrap_or_else(|_| default.into())
    };
    let file = match log_file::LogFile::open(&log_file::path()) {
        Ok(file) => Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(log_repeat::Collapse::new(file))
                .with_filter(filter("info")),
        ),
        Err(err) => {
            eprintln!("could not open {}: {err}", log_file::path().display());
            None
        }
    };
    let stderr = to_stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(log_repeat::Collapse::new(std::io::stdout))
            .with_filter(filter("info,girard=debug"))
    });
    tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .init();
}

/// The filter directives for `RUST_LOG`, or `default` without one: warnings
/// from every target first, so `RUST_LOG`'s own directives refine them.
fn log_directives(rust_log: Option<&str>, default: &str) -> String {
    match rust_log.map(str::trim).filter(|s| !s.is_empty()) {
        Some(rust_log) => format!("warn,{rust_log}"),
        None => default.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuItem, app_menus, log_directives, spelled_for};
    use gpui_kit::OperatingSystem;

    #[test]
    fn secondary_is_spelled_for_the_os() {
        assert_eq!(
            spelled_for("secondary-shift-k", OperatingSystem::Mac),
            "cmd-shift-k"
        );
        assert_eq!(
            spelled_for("secondary-shift-k", OperatingSystem::Linux),
            "ctrl-shift-k"
        );
        assert_eq!(
            spelled_for("secondary--", OperatingSystem::Windows),
            "ctrl--"
        );
        assert_eq!(
            spelled_for("secondary-{ f5", OperatingSystem::Mac),
            "cmd-{ f5"
        );
        assert_eq!(spelled_for("shift-tab", OperatingSystem::Mac), "shift-tab");
    }

    #[test]
    fn rust_log_keeps_every_targets_warnings() {
        assert_eq!(log_directives(None, "info"), "info");
        assert_eq!(log_directives(Some(" "), "info"), "info");
        assert_eq!(
            log_directives(Some("girard=info"), "info"),
            "warn,girard=info"
        );
        let filter: tracing_subscriber::EnvFilter =
            log_directives(Some("girard=info"), "info").parse().unwrap();
        assert_eq!(
            filter.max_level_hint(),
            Some(tracing::level_filters::LevelFilter::INFO)
        );
    }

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
