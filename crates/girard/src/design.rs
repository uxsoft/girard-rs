//! Girard's design language (see DESIGN.md): the light and dark themes the
//! components read, and the accent (the brand orange unless the user picks
//! another), which the theme has no slot for.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, ThemeSet};
use gpui_kit::component::{
    Sizable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    menu::{PopupMenu, PopupMenuItem},
    switch::Switch,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::store::SettingFile;

mod zoom;
pub use zoom::{
    MAX as MAX_ZOOM, MIN as MIN_ZOOM, Step as ZoomStep, Zoom, percent, px, units, zoom, zoom_by,
};

// Fixed dimensions complement the theme's 15.4px rem. Relative spacing and
// typography already inherit the 10% increase; never scale them again.
pub const CONTROL: f32 = 32.;
pub const COMPACT_CONTROL: f32 = 28.;
pub const SIDEBAR_WIDTH: f32 = 296.;
pub const SIDEBAR_MIN_WIDTH: f32 = 276.;
pub const SIDEBAR_MAX_WIDTH: f32 = 536.;
pub const SIDEBAR_FOOTER: f32 = 64.;
pub const SIDEBAR_RAIL: f32 = 56.;
pub const CANVAS_WIDTH: f32 = 420.;
pub const CANVAS_MIN_WIDTH: f32 = 320.;
/// The narrowest the conversation or board gets as the canvas widens: the
/// canvas may take the rest of the window.
pub const MAIN_MIN_WIDTH: f32 = 400.;
pub const HEADER_LOGO: f32 = 20.;
/// Height of the header band: the sidebar, session, board and canvas
/// headers, side by side, read as one toolbar with one hairline.
pub const HEADER_HEIGHT: f32 = 44.;
/// Height of the toolbar under the main pane's header band, and of the strips
/// under it.
pub const TOOLBAR_HEIGHT: f32 = 40.;
pub const FOOTER_ICON: f32 = 20.;
pub const ROW_ICON: f32 = 16.;
pub const CONTENT_WIDTH: f32 = 948.;
pub const BOARD_COLUMN: f32 = 272.;
/// All Boards: the project gutter, each stage column's narrowest, a ticket
/// chip's height, the chips a cell shows before "+N more", and the lane's
/// project tile.
pub const OVERVIEW_GUTTER: f32 = 188.;
pub const OVERVIEW_COLUMN_MIN: f32 = 120.;
pub const OVERVIEW_CHIP: f32 = 28.;
pub const OVERVIEW_CHIPS: usize = 4;
pub const OVERVIEW_TILE: f32 = 22.;
pub const BUSY_RING: f32 = 40.;

mod components;
mod motion;
mod theme;
pub use components::*;
pub use motion::*;
pub use theme::*;
// Explicit, over gpui_kit's names of the same.
pub use theme::init;

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, TestAppContext,
        Window, div,
    };

    /// Holds a spinner view and counts its own renders.
    struct Holder {
        spinner: Entity<super::SpinnerView>,
        renders: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl Render for Holder {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            div().child(self.spinner.clone())
        }
    }

    #[gpui_kit::test]
    fn a_spinner_view_turns_without_redrawing_its_parent(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
        });
        let renders = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut spinner = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let s = cx.new(|_| super::SpinnerView::new(None));
                spinner = Some(s.clone());
                Holder {
                    spinner: s,
                    renders: renders.clone(),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        let spinner = spinner.unwrap();
        let steps = std::rc::Rc::new(std::cell::Cell::new(0));
        let _observe = cx.update(|_, cx| {
            let steps = steps.clone();
            cx.observe(&spinner, move |_, _| steps.set(steps.get() + 1))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let before = renders.get();
        for _ in 0..5 {
            cx.executor().advance_clock(super::SPINNER_STEP);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(steps.get() >= 5, "it steps every SPINNER_STEP");
        assert_eq!(renders.get(), before, "its parent isn't redrawn");
    }

    #[test]
    fn the_shimmer_sweeps_in_lights_its_middle_and_leaves() {
        let lit = |phase| super::shimmer_weights(7, phase);
        assert!(
            lit(0.).iter().all(|&w| w == 0.),
            "it starts before the text"
        );
        assert!(lit(1.).iter().all(|&w| w == 0.), "and ends past it");
        let mid = lit(0.5);
        assert!(mid[3] > 0.9, "the middle is lit at {}", mid[3]);
        assert!(
            mid[0] < mid[3] && mid[6] < mid[3],
            "softer toward its edges"
        );
        let early = lit(0.3);
        assert!(early[1] > early[5], "it moves left to right");
    }

    #[test]
    fn the_accent_saves_as_hex() {
        use super::Accent;
        let accent = Accent { color: 0xFF6B35 };
        let json = serde_json::to_string(&accent).unwrap();
        assert_eq!(json, r##"{"color":"#ff6b35"}"##);
        assert_eq!(serde_json::from_str::<Accent>(&json).unwrap(), accent);
        let upper: Accent = serde_json::from_str(r##"{"color":"#FF6B35"}"##).unwrap();
        assert_eq!(upper, accent);
        assert!(serde_json::from_str::<Accent>(r##"{"color":"#ff6b3"}"##).is_err());
        assert!(serde_json::from_str::<Accent>(r##"{"color":"+ff6b3"}"##).is_err());
        assert_eq!(Accent::default().preset(), Some("Orange"));
        assert_eq!(accent.preset(), None);
    }

    /// The default keeps its hand-picked shades, so nothing changes until
    /// the user picks another accent.
    #[test]
    fn orange_keeps_its_shades() {
        use super::{ACCENT, AccentPalette, ORANGE_DARK, ORANGE_LIGHT};
        assert_eq!(
            AccentPalette::new(ACCENT),
            AccentPalette {
                light: ORANGE_LIGHT,
                dark: ORANGE_DARK
            }
        );
        // The constants are the theme's own shades.
        let set: serde_json::Value = serde_json::from_str(super::THEMES).unwrap();
        for theme in set["themes"].as_array().unwrap() {
            let shades = if theme["mode"] == "dark" {
                ORANGE_DARK
            } else {
                ORANGE_LIGHT
            };
            for (key, value) in super::theme_colors(&shades) {
                assert_eq!(theme["colors"][key], value, "{} {key}", theme["name"]);
            }
        }
    }

    /// Every preset, and colors that sit on either background, keep a
    /// visible fill and readable text on the background and the soft fill.
    #[test]
    fn derived_shades_show_and_read() {
        use super::{DARK_BACKGROUND, LIGHT_BACKGROUND, MIN_FILL_CONTRAST, contrast, shades};
        let colors = super::ACCENT_PRESETS
            .iter()
            .map(|(_, color)| *color)
            .chain([0xFFFF00, 0x000080, 0x00FF00, 0xFFFFFF, 0x000000, 0x1F1F1F]);
        for color in colors {
            for (dark, background) in [(false, LIGHT_BACKGROUND), (true, DARK_BACKGROUND)] {
                let s = shades(color, dark);
                if color != super::ACCENT {
                    assert!(
                        contrast(s.accent, background) >= MIN_FILL_CONTRAST,
                        "{color:06x} fill → {:06x}, dark {dark}",
                        s.accent
                    );
                }
                for on in [background, s.soft] {
                    assert!(
                        contrast(s.text, on) >= 4.5,
                        "{color:06x} text {:06x} on {on:06x}, dark {dark}",
                        s.text
                    );
                }
                for on in s.tint {
                    assert!(contrast(s.tint_text, on) >= 4.5, "{color:06x} tint text");
                }
            }
        }
        // Faint colors are moved in the appearance they vanish in only.
        let navy = super::accent_notes(0x000080);
        assert_eq!(
            navy,
            ["Faint on dark backgrounds, so it's lightened there."]
        );
        assert!(super::accent_notes(0x0090FF).is_empty());
        assert!(
            super::accent_notes(0xE5484D).len() == 1,
            "red reads as danger"
        );
    }

    /// Every orange shade of the themes follows the accent, except
    /// `warning`'s own.
    #[test]
    fn the_themes_follow_the_accent() {
        use super::{ORANGE_DARK, ORANGE_LIGHT};
        let set: serde_json::Value = serde_json::from_str(super::THEMES).unwrap();
        for theme in set["themes"].as_array().unwrap() {
            for (key, _) in super::theme_colors(&ORANGE_LIGHT) {
                assert!(theme["colors"][key].is_string(), "girard.json lost {key}");
            }
        }
        let orange: Vec<String> = [ORANGE_LIGHT, ORANGE_DARK]
            .iter()
            .flat_map(|s| {
                [s.accent, s.text, s.soft, s.tint_text, s.link, s.link_hover]
                    .into_iter()
                    .chain(s.tint)
            })
            .map(|c| format!("#{c:06x}"))
            .collect();
        let recolored = super::themes_json(0x30A46C).unwrap();
        for theme in recolored["themes"].as_array().unwrap() {
            for (key, value) in theme["colors"].as_object().unwrap() {
                let value = value.as_str().unwrap_or_default().to_lowercase();
                if key.starts_with("warning") || value.len() < 7 {
                    continue;
                }
                assert!(
                    !orange.contains(&value[..7].to_string()),
                    "{} {key} is still {value}",
                    theme["name"]
                );
            }
        }
        let set: gpui_kit::component::ThemeSet = serde_json::from_value(recolored).unwrap();
        assert_eq!(set.themes.len(), 2);
    }

    /// A blue accent moves "in progress" to green so the two stay apart.
    #[test]
    fn progress_moves_away_from_a_blue_accent() {
        use super::{PROGRESS_BLUE, PROGRESS_GREEN, progress_colors};
        assert_eq!(progress_colors(super::ACCENT), PROGRESS_BLUE);
        assert_eq!(progress_colors(0x0090FF), PROGRESS_GREEN);
        assert_eq!(progress_colors(0x5B5BD6), PROGRESS_GREEN);
        assert_eq!(progress_colors(0x12A594), PROGRESS_BLUE);
        assert_eq!(progress_colors(0x8B8D98), PROGRESS_BLUE);
    }

    /// Picking an accent repaints the brand colors and the theme's ring.
    #[gpui_kit::test]
    fn set_accent_recolors_brand_and_theme(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
        use gpui_kit::{Hsla, rgb};
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().to_path_buf());
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
        });
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            super::set_accent(0x30A46C, window, cx);
            assert_eq!(super::brand(cx).accent, Hsla::from(rgb(0x30A46C)));
            assert_eq!(cx.theme().ring, Hsla::from(rgb(0x30A46C)));
            assert!(cx.theme().is_dark(), "the appearance stays");
        });
        assert_eq!(
            <super::Accent as crate::store::SettingFile>::load().color,
            0x30A46C
        );
    }

    /// A saved accent survives startup, including the theme registry
    /// reapplying its themes when it changes.
    #[gpui_kit::test]
    fn a_saved_accent_survives_startup(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::{ActiveTheme as _, ThemeRegistry};
        use gpui_kit::{Hsla, rgb};
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().to_path_buf());
        std::fs::write(temp.path().join("accent.json"), r##"{"color":"#0090ff"}"##).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            ThemeRegistry::global_mut(cx);
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(super::accent(cx).color, 0x0090FF);
            assert_eq!(super::brand(cx).accent, Hsla::from(rgb(0x0090FF)));
            assert_eq!(cx.theme().ring, Hsla::from(rgb(0x0090FF)));
            assert_eq!(cx.theme().progress_bar, Hsla::from(rgb(0x0090FF)));
        });
    }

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
        for theme in set["themes"].as_array().unwrap() {
            assert!(theme["highlight"]["syntax"]["title"].is_object());
        }
    }

    /// A destructive item is red until it is disabled, when the menu mutes
    /// it like the rest.
    #[gpui_kit::test]
    fn danger_items_are_red_only_while_enabled(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::ActiveTheme as _;
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
            assert_eq!(super::danger_tint(false, cx), Some(cx.theme().danger));
            assert_eq!(super::danger_tint(true, cx), None);
        });
    }

    /// Each appearance brings its own Catppuccin syntax colors, the title
    /// a bold peach.
    #[gpui_kit::test]
    fn appearances_bring_their_syntax_colors(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
        use gpui_kit::{FontWeight, Hsla, rgb};
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
            for (mode, name, peach) in [
                (ThemeMode::Light, super::LIGHT, 0xfe640b),
                (ThemeMode::Dark, super::DARK, 0xfab387),
                (ThemeMode::Light, super::LIGHT, 0xfe640b),
            ] {
                Theme::change(mode, None, cx);
                let highlight = &cx.theme().highlight_theme;
                assert_eq!(highlight.name, name);
                assert_eq!(highlight.appearance, mode);
                let title = highlight.style("title").unwrap();
                assert_eq!(title.color, Some(Hsla::from(rgb(peach))));
                assert_eq!(title.font_weight, Some(FontWeight::BOLD));
            }
        });
    }
}
