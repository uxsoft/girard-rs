//! The keyboard shortcuts listed on the Shortcuts tab of the settings dialog.

use crate::canvas::browser;
use crate::canvas::terminal::{COPY_KEY, PASTE_KEY};
use crate::{
    CLOSE_CANVAS_TAB_KEY, CODE_REVIEW_KEY, COMMAND_PALETTE_KEY, FIND_KEY, FIND_NEXT_KEY,
    FIND_PREVIOUS_KEY, FOCUS_COMPOSER_KEY, MOVE_TICKET_KEY, NEW_TICKET_KEY, NEXT_SESSION_ALT_KEY,
    NEXT_SESSION_KEY, NEXT_WAITING_KEY, OPEN_ALL_BOARDS_KEY, OPEN_FILE_KEY, OPEN_HOME_KEY,
    OPEN_KANBAN_KEY, OPEN_SESSION_KEYS, OPEN_SETTINGS_KEY, PREVIOUS_SESSION_ALT_KEY,
    PREVIOUS_SESSION_KEY, QUIT_KEY, RESET_ZOOM_KEY, TOGGLE_CANVAS_KEY, TOGGLE_SIDEBAR_KEY,
    ZOOM_IN_KEY, ZOOM_OUT_KEY,
};

pub(crate) struct Shortcut {
    /// Keystrokes in `Keystroke::parse` syntax; several are alternatives.
    pub keys: &'static [&'static str],
    pub action: &'static str,
}

const fn shortcut(keys: &'static [&'static str], action: &'static str) -> Shortcut {
    Shortcut { keys, action }
}

pub(crate) const GROUPS: &[(&str, &[Shortcut])] = &[
    (
        "General",
        &[
            shortcut(&[COMMAND_PALETTE_KEY], "Open the command palette"),
            shortcut(&[OPEN_FILE_KEY], "Find a file"),
            shortcut(&[OPEN_SETTINGS_KEY], "Open settings"),
            shortcut(&[QUIT_KEY], "Quit Girard"),
            shortcut(&[TOGGLE_SIDEBAR_KEY], "Collapse or expand the sidebar"),
            shortcut(&[TOGGLE_CANVAS_KEY], "Show or hide the canvas"),
            shortcut(&[ZOOM_IN_KEY, ZOOM_OUT_KEY], "Larger or smaller interface"),
            shortcut(&[RESET_ZOOM_KEY], "Interface at its normal size"),
            shortcut(
                &[CLOSE_CANVAS_TAB_KEY],
                "Close the canvas's tab, or the canvas once it has none (with focus in it)",
            ),
        ],
    ),
    (
        "Navigation",
        &[
            shortcut(&[OPEN_HOME_KEY], "Open Home"),
            shortcut(&[OPEN_ALL_BOARDS_KEY], "Open All Boards"),
            shortcut(&[NEXT_SESSION_KEY, NEXT_SESSION_ALT_KEY], "Next session"),
            shortcut(
                &[PREVIOUS_SESSION_KEY, PREVIOUS_SESSION_ALT_KEY],
                "Previous session",
            ),
            shortcut(
                &[OPEN_SESSION_KEYS[0], OPEN_SESSION_KEYS[8]],
                "Open session 1 to 9, top to bottom",
            ),
            shortcut(
                &[NEXT_WAITING_KEY],
                "Next conversation that needs you, then the next finished one",
            ),
            shortcut(&[FOCUS_COMPOSER_KEY], "Focus the message box"),
        ],
    ),
    (
        "Command palette",
        &[
            shortcut(&["up", "down"], "Move the selection"),
            shortcut(&["enter"], "Open or run the selection"),
            shortcut(&["escape"], "Clear the search, then close the palette"),
            shortcut(&["backspace"], "Search everything, not only files"),
        ],
    ),
    (
        "Projects & Kanban",
        &[
            shortcut(&[OPEN_KANBAN_KEY], "Open the project's Kanban board"),
            shortcut(&[NEW_TICKET_KEY], "New ticket, from anywhere"),
            shortcut(
                &[MOVE_TICKET_KEY],
                "Move the ticket to its next stage (in its conversation)",
            ),
            shortcut(
                &[CODE_REVIEW_KEY],
                "Switch between a ticket's conversation and its code review",
            ),
            shortcut(&["escape"], "Cancel dragging a ticket"),
        ],
    ),
    (
        "Find in conversation",
        &[
            shortcut(&[FIND_KEY], "Search the conversation"),
            shortcut(&["enter", FIND_NEXT_KEY], "Next match"),
            shortcut(&["shift-enter", FIND_PREVIOUS_KEY], "Previous match"),
            shortcut(&["escape"], "Close the search"),
        ],
    ),
    (
        "Files",
        &[
            shortcut(&["up", "down"], "Move the selection"),
            shortcut(&["left", "right"], "Close or open a folder"),
            shortcut(&["enter"], "Open the file"),
            shortcut(&["f2"], "Rename in place (Enter keeps it, Esc cancels)"),
            shortcut(&["delete"], "Move to Trash"),
        ],
    ),
    (
        "Terminal",
        &[
            shortcut(&[COPY_KEY], "Copy the selection"),
            shortcut(&[PASTE_KEY], "Paste"),
            shortcut(
                &["shift-pageup", "shift-pagedown"],
                "Scroll through the output",
            ),
        ],
    ),
    (
        "Browser",
        &[
            shortcut(&[browser::FOCUS_URL_KEY], "Go to the address bar"),
            shortcut(&browser::RELOAD_KEYS, "Reload the page"),
            shortcut(browser::BACK_KEYS, "Back"),
            shortcut(browser::FORWARD_KEYS, "Forward"),
            shortcut(browser::DEVTOOLS_KEYS, "Show or hide DevTools"),
            shortcut(
                &[browser::COPY_KEY, browser::CUT_KEY, browser::PASTE_KEY],
                "Copy, cut or paste in the page",
            ),
        ],
    ),
    (
        "Composer",
        &[
            shortcut(&["enter"], "Send message"),
            shortcut(&["shift-enter"], "New line"),
            shortcut(&["secondary-enter"], "Send now, into the running turn"),
            shortcut(&["escape"], "Stop the agent (press it twice)"),
            shortcut(&["@"], "Name a file in the message"),
            shortcut(&["alt-up", "alt-down"], "Previous or next message of yours"),
        ],
    ),
    (
        "Cards waiting for you, with the message box empty",
        &[
            shortcut(&["enter"], "Allow, or submit the answer"),
            shortcut(&["shift-enter"], "Always allow"),
            shortcut(&["escape"], "Deny, or keep planning"),
            shortcut(&["1", "9"], "Pick option 1 to 9"),
        ],
    ),
    (
        "Slash commands & files",
        &[
            shortcut(&["up", "down"], "Move the selection"),
            shortcut(&["tab"], "Insert the command or file"),
            shortcut(&["enter"], "Run the command, or insert the file"),
            shortcut(&["escape"], "Dismiss the popup"),
        ],
    ),
    (
        "Image viewer",
        &[
            shortcut(&["left", "right"], "Previous or next image"),
            shortcut(&["=", "-"], "Zoom in or out"),
            shortcut(&["0"], "Fit to window"),
            shortcut(&["1"], "Actual size"),
            shortcut(&["escape"], "Close the viewer"),
        ],
    ),
    (
        "Dialogs & forms",
        &[
            shortcut(&["enter"], "Submit the form"),
            shortcut(&["escape"], "Close the dialog"),
        ],
    ),
];

/// The groups and shortcuts matching every whitespace-separated term of `query`
/// in the group name, the action, or a key (raw like `escape` or shown like `Esc`).
pub(crate) fn search(
    query: &str,
    os: gpui_kit::OperatingSystem,
) -> Vec<(&'static str, Vec<&'static Shortcut>)> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    GROUPS
        .iter()
        .map(|(group, shortcuts)| {
            let hits = shortcuts
                .iter()
                .filter(|s| {
                    let mut haystack = format!("{group} {}", s.action);
                    for key in s.keys {
                        haystack.push(' ');
                        haystack.push_str(key);
                        if let Ok(stroke) = crate::keystroke(key, os) {
                            haystack.push(' ');
                            haystack.push_str(&gpui_kit::component::kbd::Kbd::format(&stroke));
                        }
                    }
                    let haystack = haystack.to_lowercase();
                    terms.iter().all(|t| haystack.contains(t.as_str()))
                })
                .collect::<Vec<_>>();
            (*group, hits)
        })
        .filter(|(_, hits)| !hits.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::OperatingSystem;

    fn search(query: &str) -> Vec<(&'static str, Vec<&'static Shortcut>)> {
        super::search(query, OperatingSystem::Linux)
    }

    fn actions(query: &str) -> Vec<&'static str> {
        search(query)
            .into_iter()
            .flat_map(|(_, hits)| hits)
            .map(|s| s.action)
            .collect()
    }

    #[test]
    fn search_filters_by_action_group_and_key() {
        assert_eq!(search("").len(), GROUPS.len());
        assert_eq!(actions("SIDEBAR"), ["Collapse or expand the sidebar"]);
        assert_eq!(
            actions("composer"),
            [
                "Send message",
                "New line",
                "Send now, into the running turn",
                "Stop the agent (press it twice)",
                "Name a file in the message",
                "Previous or next message of yours",
            ]
        );
        assert_eq!(
            actions("shift enter"),
            [
                "Move the ticket to its next stage (in its conversation)",
                "Previous match",
                "New line",
                "Always allow",
            ]
        );
        assert_eq!(actions("find match"), ["Next match", "Previous match"]);
        assert!(actions("esc").contains(&"Cancel dragging a ticket"));
        assert!(actions("escape").contains(&"Close the dialog"));
        assert_eq!(
            actions("session"),
            [
                "Next session",
                "Previous session",
                "Open session 1 to 9, top to bottom",
            ]
        );
        assert!(search("no such shortcut").is_empty());
    }

    #[test]
    fn every_key_parses() {
        for os in [
            OperatingSystem::Mac,
            OperatingSystem::Linux,
            OperatingSystem::Windows,
        ] {
            for (_, shortcuts) in GROUPS {
                for s in *shortcuts {
                    for key in s.keys {
                        crate::keystroke(key, os).unwrap_or_else(|e| panic!("{key}: {e}"));
                    }
                }
            }
        }
    }
}
