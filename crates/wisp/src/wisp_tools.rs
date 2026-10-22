//! Which of Wisp's own tools ([`local_server::TOOL_GROUPS`]) agents get.
//! Kept in its own file, like the appearance, so stale workspace saves cannot
//! overwrite a change made in the settings dialog.

use std::collections::BTreeSet;

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::local_server::{DisabledTools, Scope, TOOL_GROUPS, enabled_tools};

const FILE: &str = "wisp_tools.json";

/// Saved as the groups and tools turned off, so ones added later start on.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    disabled: BTreeSet<String>,
}

#[derive(Default)]
struct WispTools {
    /// Shared with the session messaging server, which reads it per request.
    disabled: DisabledTools,
}
impl Global for WispTools {}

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
    cx.default_global::<WispTools>().disabled.clone()
}

fn disabled(cx: &App) -> BTreeSet<String> {
    cx.try_global::<WispTools>()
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

/// Whether any tool of `scope` is on, so its sessions get the server.
#[cfg(test)]
pub fn any_enabled(scope: Scope, cx: &App) -> bool {
    any_enabled_for(scope, None, cx)
}

/// Whether any tool of `scope` is on and allowed by an agent's `allowed`
/// list (`None` for no agent).
pub fn any_enabled_for(scope: Scope, allowed: Option<&BTreeSet<String>>, cx: &App) -> bool {
    enabled_tools(&disabled(cx), scope)
        .into_iter()
        .any(|tool| crate::local_server::agent_allows(allowed, tool))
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
    crate::store::save_setting(FILE, &saved, "Wisp tools", window, cx);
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
