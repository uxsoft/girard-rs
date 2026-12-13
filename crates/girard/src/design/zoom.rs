//! Interface zoom: Settings › General's "Interface size" and Cmd/Ctrl with
//! +, - and 0.
//!
//! The themes carry the zoomed font sizes and corners, so everything sized in
//! rems follows by itself. Fixed sizes go through [`px`], which stands in for
//! the toolkit's: sizes written in code, saved ones included, are *units*
//! (pixels at 100%), and what is measured on screen is `Pixels`. [`units`]
//! turns the latter into the former; `gpui_kit::px` makes `Pixels` of a number
//! that was measured.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui_kit::{App, Global, Pixels, Window};

use crate::store::SettingFile;

pub const MIN: u32 = 80;
pub const MAX: u32 = 150;
const STEP: u32 = 10;

/// The zoom in percent, saved apart from the workspace's settings like the
/// appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Zoom {
    percent: u32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self { percent: 100 }
    }
}

impl Global for Zoom {}

impl SettingFile for Zoom {
    const FILE: &'static str = "zoom.json";
    const WHAT: &'static str = "the interface size";
}

/// Which way to zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    In,
    Out,
    Reset,
}

impl Zoom {
    pub fn percent(self) -> u32 {
        self.percent
    }

    /// The zoom one `step` on, within [`MIN`] and [`MAX`].
    pub fn step(self, step: Step) -> Self {
        Self {
            percent: match step {
                Step::In => self.percent + STEP,
                Step::Out => self.percent.saturating_sub(STEP),
                Step::Reset => 100,
            },
        }
        .valid()
    }

    /// A hand-edited file may say anything.
    fn valid(self) -> Self {
        let percent = self.percent.clamp(MIN, MAX);
        Self {
            percent: (percent + STEP / 2) / STEP * STEP,
        }
    }
}

// Tests run side by side in one process, each with its own zoom.
#[cfg(not(test))]
static PERCENT: AtomicU32 = AtomicU32::new(100);
#[cfg(test)]
thread_local! {
    static PERCENT: AtomicU32 = const { AtomicU32::new(100) };
}

fn with_percent<R>(f: impl FnOnce(&AtomicU32) -> R) -> R {
    #[cfg(not(test))]
    return f(&PERCENT);
    #[cfg(test)]
    PERCENT.with(f)
}

/// The zoom in percent, where there is no `App` at hand to ask [`zoom`].
pub fn percent() -> u32 {
    with_percent(|percent| percent.load(Ordering::Relaxed))
}

/// `units` on screen. Hairlines stay as thin as they are.
pub fn px(units: f32) -> Pixels {
    gpui_kit::px(if units.abs() <= 1. {
        units
    } else {
        units * percent() as f32 / 100.
    })
}

/// A measured length in units, as [`px`] takes them.
pub fn units(length: Pixels) -> f32 {
    f32::from(length) * 100. / percent() as f32
}

/// The zoom in use.
pub fn zoom(cx: &App) -> Zoom {
    cx.try_global::<Zoom>().copied().unwrap_or_default()
}

/// Puts the saved zoom in place, before the themes are made.
pub(super) fn init(cx: &mut App) {
    put(Zoom::load().valid(), cx);
}

fn put(zoom: Zoom, cx: &mut App) {
    with_percent(|percent| percent.store(zoom.percent, Ordering::Relaxed));
    cx.set_global(zoom);
}

/// Zooms every window by one `step` and saves it.
pub fn zoom_by(step: Step, window: &mut Window, cx: &mut App) {
    let next = zoom(cx).step(step);
    if next != zoom(cx) {
        next.save(window, cx);
        put(next, cx);
        super::reload_themes(window, cx);
    }
}

/// Girard's themes with their font sizes and corners zoomed.
pub(super) fn scale_themes(themes: &mut serde_json::Value) {
    let factor = f64::from(percent()) / 100.;
    for theme in themes["themes"].as_array_mut().into_iter().flatten() {
        for key in ["font.size", "mono_font.size"] {
            if let Some(size) = theme[key].as_f64() {
                theme[key] = (size * factor).into();
            }
        }
        // The theme takes whole corners only.
        for key in ["radius", "radius.lg"] {
            if let Some(radius) = theme[key].as_f64() {
                theme[key] = ((radius * factor).round() as u64).into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::ActiveTheme as _;

    #[test]
    fn steps_stay_within_the_range() {
        let mut zoom = Zoom::default();
        for _ in 0..9 {
            zoom = zoom.step(Step::In);
        }
        assert_eq!(zoom.percent(), MAX);
        assert_eq!(zoom.step(Step::Reset), Zoom::default());
        for _ in 0..9 {
            zoom = zoom.step(Step::Out);
        }
        assert_eq!(zoom.percent(), MIN);
        assert_eq!(Zoom { percent: 7 }.valid().percent(), MIN);
        assert_eq!(Zoom { percent: 117 }.valid().percent(), 120);
    }

    /// Text, corners and fixed sizes grow together, hairlines don't, and a
    /// measured length turns back into what was asked for. It survives a
    /// restart and a change of appearance.
    #[gpui_kit::test]
    fn zooms_the_themes_and_fixed_sizes(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::{Theme, ThemeMode};
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().to_path_buf());
        std::fs::write(temp.path().join("zoom.json"), r#"{"percent":120}"#).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                Theme::change(mode, None, cx);
                let theme = cx.theme();
                assert!((f32::from(theme.font_size) - 15.4 * 1.2).abs() < 0.01);
                assert!((f32::from(theme.mono_font_size) - 13. * 1.2).abs() < 0.01);
                assert_eq!(theme.radius, gpui_kit::px(8.));
            }
            assert_eq!(px(100.), gpui_kit::px(120.));
            assert_eq!(px(1.), gpui_kit::px(1.));
            assert_eq!(units(px(296.)).round(), 296.);
            // A terminal with a size of its own follows as well.
            cx.set_global(crate::canvas::terminal::font::TerminalFont {
                size: Some(20.),
                ..Default::default()
            });
            let (_, size) = crate::canvas::terminal::font::resolved(cx);
            assert_eq!(size, gpui_kit::px(24.));
        });
    }
}
