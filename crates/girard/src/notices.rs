//! Warnings settings panes show: secrets that only last until reboot, and a
//! settings file that couldn't be read; and the notification for a failed
//! action.

use crate::design::px;
use gpui_kit::component::{Icon, IconName, Sizable as _, Theme, h_flex};
use gpui_kit::*;

/// A warning when secrets only last until reboot: Linux without a Secret
/// Service (GNOME Keyring, or KWallet with its Secret Service enabled) or
/// `systemd-creds` (systemd 256 or later).
pub fn keychain_warning(theme: &Theme) -> Option<AnyElement> {
    if secrets::is_persistent() {
        return None;
    }
    Some(
        h_flex()
            .gap_2()
            .items_start()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.warning)
            .text_xs()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(theme.warning),
            )
            .child(div().flex_1().min_w_0().whitespace_normal().child(
                "No system keyring (Secret Service) or systemd credential encryption is \
                 available, so API keys and MCP values are kept in memory and forgotten when \
                 you restart the computer. Install GNOME Keyring or KWallet, or use systemd \
                 256 or later, to keep them.",
            ))
            .into_any_element(),
    )
}

/// Why a settings file couldn't be read, so changes aren't saved.
pub fn file_warning(error: &str, theme: &Theme) -> AnyElement {
    h_flex()
        .gap_2()
        .items_start()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(px(14.))
                .text_color(theme.warning),
        )
        .child(div().flex_1().min_w_0().child(error.to_string()))
        .into_any_element()
}

/// Tells the user an action failed: "Couldn't {what}: {error}", with the
/// error's causes.
pub fn report_failure(
    window: &mut Window,
    what: &str,
    error: impl std::fmt::Display,
    cx: &mut App,
) {
    use gpui_kit::component::WindowExt as _;
    window.push_notification(format!("Couldn't {what}: {error:#}"), cx);
}
