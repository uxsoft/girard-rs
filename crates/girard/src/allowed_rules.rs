//! The list of saved "Always allow" rules, each with a remove button: a
//! project's in its settings, every project's in Settings › Permissions.

use std::collections::BTreeSet;

use gpui_kit::component::{
    IconName, Sizable as _, Theme, button::Button, button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::*;

use crate::session::allow_key_parts;

/// What a saved rule shows: the tool, and its command or "Any use".
fn rule_parts(key: &str) -> (&str, &str) {
    match allow_key_parts(key) {
        (tool, Some(command)) => (tool, command),
        (tool, None) => (tool, "Any use"),
    }
}

/// Rules `keys`, or `empty` when there are none; `on_remove` gets the key
/// whose ✕ was clicked. `id` names the list in element ids.
pub fn render(
    id: &'static str,
    keys: &BTreeSet<String>,
    empty: &'static str,
    theme: &Theme,
    on_remove: impl Fn(String, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    if keys.is_empty() {
        return div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(empty)
            .into_any_element();
    }
    v_flex()
        .children(keys.iter().enumerate().map(|(ix, key)| {
            let (tool, rule) = rule_parts(key);
            let on_remove = on_remove.clone();
            let key = key.clone();
            h_flex()
                .gap_3()
                .py_1()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(tool.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_family(theme.mono_font_family.clone())
                        .truncate()
                        .child(rule.to_string()),
                )
                .child(
                    Button::new((id, ix))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Remove: ask again before this runs")
                        .on_click(move |_, window, cx| on_remove(key.clone(), window, cx)),
                )
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::rule_parts;

    #[test]
    fn rules_show_their_tool_and_command() {
        assert_eq!(rule_parts("Bash:cargo test"), ("Bash", "cargo test"));
        assert_eq!(rule_parts("Bash:a:b"), ("Bash", "a:b"));
        assert_eq!(rule_parts("Edit"), ("Edit", "Any use"));
        assert_eq!(
            rule_parts("mcp__jira__search"),
            ("mcp__jira__search", "Any use")
        );
    }
}
