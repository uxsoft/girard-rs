//! The terminal's font: a family and size picked in Settings → General, each
//! following the theme's monospace font until set.

use std::sync::OnceLock;

use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::*;

const FILE: &str = "terminal.json";

/// The sizes the settings accept, in pixels.
pub const MIN_SIZE: f32 = 8.;
pub const MAX_SIZE: f32 = 32.;

/// Characters whose advances must match for a family to count as monospace.
const PROBE: &str = "imW.";

/// Kept in its own file, like the appearance, so stale workspace saves cannot
/// overwrite a change made in the settings dialog.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TerminalFont {
    /// `None` follows the theme's monospace family.
    pub family: Option<String>,
    /// In pixels; `None` follows the theme's monospace size.
    pub size: Option<f32>,
}
impl Global for TerminalFont {}

fn parse(bytes: &[u8]) -> TerminalFont {
    serde_json::from_slice(bytes).unwrap_or_default()
}

pub fn init(cx: &mut App) {
    let saved = std::fs::read(crate::store::data_dir().join(FILE))
        .map(|bytes| parse(&bytes))
        .unwrap_or_default();
    cx.set_global(saved);
}

pub fn preference(cx: &App) -> TerminalFont {
    cx.try_global::<TerminalFont>().cloned().unwrap_or_default()
}

pub fn set(value: TerminalFont, window: &mut Window, cx: &mut App) {
    let result = serde_json::to_vec_pretty(&value)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::store::write_atomic(&crate::store::data_dir().join(FILE), &bytes));
    if let Err(err) = result {
        tracing::warn!("saving terminal font: {err:#}");
        window.push_notification(
            "Couldn't save the terminal font. The change applies until restart.",
            cx,
        );
    }
    cx.set_global(value);
}

/// The family and size terminals draw with.
pub fn resolved(cx: &App) -> (SharedString, Pixels) {
    let theme = cx.theme();
    let preference = cx.try_global::<TerminalFont>();
    // Listing the installed families is only worth it for a chosen one.
    let installed = match preference.and_then(|p| p.family.as_ref()) {
        Some(_) => installed_families(cx.text_system()),
        None => &[],
    };
    pick(
        preference,
        installed,
        &theme.mono_font_family,
        theme.mono_font_size,
    )
}

/// The preference where it can be honoured, the theme's font elsewhere: GPUI
/// cannot lay out a family that is no longer installed.
fn pick(
    preference: Option<&TerminalFont>,
    installed: &[String],
    theme_family: &SharedString,
    theme_size: Pixels,
) -> (SharedString, Pixels) {
    let family = preference
        .and_then(|p| p.family.as_ref())
        .filter(|family| installed.binary_search(family).is_ok())
        .map(|family| SharedString::from(family.clone()))
        .unwrap_or_else(|| theme_family.clone());
    let size = preference
        .and_then(|p| p.size)
        .filter(|size| size.is_finite())
        .map(|size| px(size.clamp(MIN_SIZE, MAX_SIZE)))
        .unwrap_or(theme_size);
    (family, size)
}

/// The families installed on the machine, sorted, listed once per process:
/// enumerating them takes around a hundred milliseconds on macOS, and they do
/// not change while Girard runs.
fn installed_families(text_system: &TextSystem) -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| text_system.all_font_names())
}

/// The installed monospace families, sorted. Slow the first time, since it
/// loads every family: call it off the main thread.
pub fn monospace_families(text_system: &TextSystem) -> &'static [SharedString] {
    static FAMILIES: OnceLock<Vec<SharedString>> = OnceLock::new();
    FAMILIES.get_or_init(|| {
        installed_families(text_system)
            .iter()
            // Dot-prefixed families are the system's private ones.
            .filter(|name| !name.starts_with('.'))
            .filter(|name| is_monospace_family(text_system, name))
            .map(|name| SharedString::from(name.clone()))
            .collect()
    })
}

fn is_monospace_family(text_system: &TextSystem, family: &str) -> bool {
    let id = text_system.resolve_font(&font(family.to_owned()));
    // A family that failed to load resolves to a fallback font.
    if text_system
        .get_font_for_id(id)
        .is_none_or(|font| font.family.as_ref() != family)
    {
        return false;
    }
    // A missing glyph (symbol and emoji fonts) rules the family out.
    let advances: Option<Vec<f32>> = PROBE
        .chars()
        .map(|ch| {
            let advance = text_system.advance(id, px(16.), ch).ok()?;
            Some(f32::from(advance.width))
        })
        .collect();
    advances.is_some_and(|advances| is_monospace(&advances))
}

fn is_monospace(advances: &[f32]) -> bool {
    advances.first().is_some_and(|&first| {
        first > 0.
            && advances
                .iter()
                .all(|advance| (advance - first).abs() < 0.01)
    })
}

#[cfg(test)]
mod tests {
    use super::{FILE, MIN_SIZE, TerminalFont, init, is_monospace, parse, pick, preference};
    use gpui_kit::{SharedString, TestAppContext, px};

    #[test]
    fn monospace_needs_equal_positive_advances() {
        assert!(is_monospace(&[9.6, 9.6, 9.6, 9.6]));
        assert!(is_monospace(&[9.6, 9.601, 9.6, 9.6]));
        assert!(!is_monospace(&[3.5, 13.3, 15.1, 4.4]));
        assert!(!is_monospace(&[0., 0., 0., 0.]));
        assert!(!is_monospace(&[]));
    }

    #[test]
    fn preference_round_trips_and_survives_bad_files() {
        let font = TerminalFont {
            family: Some("Monaco".into()),
            size: Some(14.),
        };
        assert_eq!(parse(&serde_json::to_vec(&font).unwrap()), font);
        assert_eq!(parse(b"not json"), TerminalFont::default());
        assert_eq!(parse(b"{}"), TerminalFont::default());
        assert_eq!(
            parse(br#"{ "size": 12 }"#),
            TerminalFont {
                family: None,
                size: Some(12.)
            }
        );
    }

    #[gpui_kit::test]
    fn init_loads_the_saved_preference(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().to_path_buf());
        cx.update(|cx| {
            assert_eq!(preference(cx), TerminalFont::default());
            std::fs::write(temp.path().join(FILE), br#"{ "family": "Menlo" }"#).unwrap();
            init(cx);
            assert_eq!(
                preference(cx),
                TerminalFont {
                    family: Some("Menlo".into()),
                    size: None
                }
            );
        });
    }

    #[test]
    fn falls_back_to_the_theme() {
        let theme = SharedString::from("Menlo");
        let installed = ["Courier New".to_string(), "Menlo".into(), "Monaco".into()];
        let pick = |font: Option<&TerminalFont>| pick(font, &installed, &theme, px(13.));

        assert_eq!(pick(None), (theme.clone(), px(13.)));
        assert_eq!(
            pick(Some(&TerminalFont::default())),
            (theme.clone(), px(13.))
        );
        let chosen = TerminalFont {
            family: Some("Monaco".into()),
            size: Some(15.),
        };
        assert_eq!(pick(Some(&chosen)), ("Monaco".into(), px(15.)));
        let uninstalled = TerminalFont {
            family: Some("Fira Code".into()),
            size: None,
        };
        assert_eq!(pick(Some(&uninstalled)), (theme.clone(), px(13.)));
        let tiny = TerminalFont {
            family: None,
            size: Some(2.),
        };
        assert_eq!(pick(Some(&tiny)), (theme.clone(), px(MIN_SIZE)));
        let huge = TerminalFont {
            family: None,
            size: Some(f32::INFINITY),
        };
        assert_eq!(pick(Some(&huge)), (theme, px(13.)));
    }
}
