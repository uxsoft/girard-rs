//! Wisp's design language (see DESIGN.md): the light and dark themes the
//! components read, and the brand orange, which the theme has no slot for.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeRegistry};
use gpui_kit::*;

const THEMES: &str = include_str!("../assets/themes/wisp.json");
const LIGHT: &str = "Wisp Light";
const DARK: &str = "Wisp Dark";

/// Registers the Wisp themes and applies the one matching the system
/// appearance. Call after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    if let Err(err) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEMES) {
        tracing::error!("Wisp themes: {err:#}");
    }
    let themes = ThemeRegistry::global(cx).themes();
    let (light, dark) = (themes.get(LIGHT).cloned(), themes.get(DARK).cloned());
    if let Some(theme) = light {
        Theme::global_mut(cx).light_theme = theme;
    }
    if let Some(theme) = dark {
        Theme::global_mut(cx).dark_theme = theme;
    }
    Theme::sync_system_appearance(None, cx);
}

/// Follows the system switching between light and dark.
pub fn follow_system_appearance(window: &mut Window) {
    window
        .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
        .detach();
}

/// The brand orange: CSS `orange`.
pub const ACCENT: u32 = 0xFFA500;

/// The brand orange and the colors that go with it.
#[derive(Clone, Copy)]
pub struct Brand {
    /// Status that is live: working dots, progress, focus, the send button.
    pub accent: Hsla,
    /// Orange text and icons, dark enough to read on the background.
    pub accent_text: Hsla,
    /// Soft orange fill behind accent text: badges, tokens, icon tiles.
    pub accent_soft: Hsla,
    /// Text and icons on a solid `accent` fill.
    pub on_accent: Hsla,
}

pub fn brand(cx: &App) -> Brand {
    let dark = cx.theme().is_dark();
    Brand {
        accent: rgb(ACCENT).into(),
        accent_text: rgb(if dark { 0xFFB733 } else { 0x9A5800 }).into(),
        accent_soft: rgb(if dark { 0x3A2A0E } else { 0xFFF2DB }).into(),
        on_accent: rgb(0x1A1100).into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn themes_parse() {
        let set: serde_json::Value = serde_json::from_str(super::THEMES).unwrap();
        let names: Vec<&str> = set["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, [super::LIGHT, super::DARK]);
    }
}
