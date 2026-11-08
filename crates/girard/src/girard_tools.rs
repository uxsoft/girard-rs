//! Which of Girard's own tools ([`local_server::TOOL_GROUPS`]) agents get.
//! Kept in its own file, like the appearance, so stale workspace saves cannot
//! overwrite a change made in the settings dialog.

use std::collections::BTreeSet;

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::local_server::{DisabledTools, TOOL_GROUPS, enabled_tools};

pub const FILE: &str = "girard_tools.json";

/// Saved as the groups and tools turned off, so ones added later start on.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    disabled: BTreeSet<String>,
}

#[derive(Default)]
struct GirardTools {
    /// Shared with the session messaging server, which reads it per request.
    disabled: DisabledTools,
}
impl Global for GirardTools {}

fn parse(bytes: &[u8]) -> BTreeSet<String> {
    let saved: Saved = serde_json::from_slice(bytes).unwrap_or_default();
    saved
        .disabled
        .into_iter()
        .filter(|id| TOOL_GROUPS.iter().any(|g| g.id == id || g.has(id)))
        .collect()
}

pub fn init(cx: &mut App) {
    let disabled = std::fs::read(crate::store::data_dir().join(FILE))
        .map(|bytes| parse(&bytes))
        .unwrap_or_default();
    *write(&shared(cx)) = disabled;
}

/// The set the messaging server checks; the same one for the app's lifetime.
pub fn shared(cx: &mut App) -> DisabledTools {
    cx.default_global::<GirardTools>().disabled.clone()
}

fn disabled(cx: &App) -> BTreeSet<String> {
    cx.try_global::<GirardTools>()
        .map(|t| t.disabled.read().unwrap_or_else(|e| e.into_inner()).clone())
        .unwrap_or_default()
}

fn write(set: &DisabledTools) -> std::sync::RwLockWriteGuard<'_, BTreeSet<String>> {
    set.write().unwrap_or_else(|e| e.into_inner())
}

/// Whether the group or tool `id` is switched on, regardless of its group.
pub fn enabled(id: &str, cx: &App) -> bool {
    !disabled(cx).contains(id)
}

/// Whether any tool is on, so project sessions get the server.
#[cfg(test)]
pub fn any_enabled(cx: &App) -> bool {
    any_enabled_for(None, true, false, cx)
}

/// Whether any tool is on and allowed by an agent's `allowed` list (`None`
/// for no agent), counting only those that don't need a project for a
/// session without one, and the Questions group only for an `ask_user`
/// session (see [`crate::local_server::SessionScope`]).
pub fn any_enabled_for(
    allowed: Option<&BTreeSet<String>>,
    has_project: bool,
    ask_user: bool,
    cx: &App,
) -> bool {
    let scope = crate::local_server::SessionScope {
        allowed: allowed.cloned(),
        no_project: !has_project,
        ask_user,
    };
    enabled_tools(&disabled(cx))
        .into_iter()
        .any(|tool| crate::local_server::session_allows(&scope, tool))
}

pub fn set_enabled(id: &str, on: bool, window: &mut Window, cx: &mut App) {
    let set = shared(cx);
    let saved = {
        let mut disabled = write(&set);
        if on {
            disabled.remove(id);
        } else {
            disabled.insert(id.to_string());
        }
        Saved {
            disabled: disabled.clone(),
        }
    };
    crate::store::save_setting(FILE, &saved, "Girard tools", window, cx);
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, Saved, parse};

    #[test]
    fn keeps_only_known_disabled_ids() {
        let json =
            br#"{ "disabled": ["intercom", "send_message", "tickets", "edit_ticket", "gone"] }"#;
        assert_eq!(
            parse(json),
            BTreeSet::from(
                ["intercom", "send_message", "tickets", "edit_ticket"].map(String::from)
            )
        );
        assert!(parse(b"not json").is_empty());
        assert!(parse(b"{}").is_empty());
        let saved = Saved {
            disabled: BTreeSet::from(["list_sessions".to_string()]),
        };
        let bytes = serde_json::to_vec(&saved).unwrap();
        assert_eq!(serde_json::from_slice::<Saved>(&bytes).unwrap(), saved);
    }
}
