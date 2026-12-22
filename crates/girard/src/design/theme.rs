//! The light and dark themes, the appearance setting and the accent.

use super::*;

pub(super) const THEMES: &str = include_str!("../../assets/themes/girard.json");
pub(super) const LIGHT: &str = "Girard Light";
pub(super) const DARK: &str = "Girard Dark";

/// Installs the Girard themes in the saved accent and applies the saved
/// appearance preference. Call after `gpui_kit::init`.
///
/// The themes stay out of the `ThemeRegistry`: it never replaces a theme it
/// has, and on every change it puts back the light and dark themes it
/// holds by name, which would undo the accent.
pub fn init(cx: &mut App) {
    let accent = Accent::load();
    cx.set_global(accent);
    cx.set_global(AccentPalette::new(accent.color));
    zoom::init(cx);
    install_themes(accent.color, cx);
    cx.set_global(Appearance::load());
    apply(None, cx);
    // Tests see each change settled at once; those about motion, and the
    // benches, turn it back on.
    #[cfg(test)]
    cx.set_reduce_motion(true);
}

/// Makes Girard's themes in `color` the light and dark themes; the next
/// [`apply`] shows them.
pub(super) fn install_themes(color: u32, cx: &mut App) {
    let set = match themes_json(color).and_then(serde_json::from_value::<ThemeSet>) {
        Ok(set) => set,
        Err(err) => {
            tracing::error!("Girard themes: {err:#}");
            return;
        }
    };
    for theme in set.themes {
        let name = theme.name.clone();
        let theme = std::rc::Rc::new(theme);
        if name == LIGHT {
            Theme::global_mut(cx).light_theme = theme;
        } else if name == DARK {
            Theme::global_mut(cx).dark_theme = theme;
        }
    }
}

/// Saves the accent and repaints every window in it.
pub fn set_accent(color: u32, window: &mut Window, cx: &mut App) {
    Accent { color }.save(window, cx);
    cx.set_global(AccentPalette::new(color));
    reload_themes(window, cx);
}

/// Makes the themes again and shows the one for the mode in use.
pub(super) fn reload_themes(window: &mut Window, cx: &mut App) {
    install_themes(accent(cx).color, cx);
    let mode = cx.theme().mode;
    Theme::change(mode, Some(window), cx);
}

/// Kept separately from workspace settings so stale workspace saves cannot
/// overwrite a change made in the settings dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}
impl Global for Appearance {}

impl SettingFile for Appearance {
    const FILE: &'static str = "appearance.json";
    const WHAT: &'static str = "appearance";
}

pub fn preference(cx: &App) -> Appearance {
    *cx.global::<Appearance>()
}

pub(super) fn apply(window: Option<&mut Window>, cx: &mut App) {
    match preference(cx) {
        Appearance::System => Theme::sync_system_appearance(window, cx),
        Appearance::Light => Theme::change(ThemeMode::Light, window, cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
}

pub fn set_appearance(value: Appearance, window: &mut Window, cx: &mut App) {
    value.save(window, cx);
    apply(Some(window), cx);
}

pub fn toggle_appearance(window: &mut Window, cx: &mut App) {
    let value = if cx.theme().is_dark() {
        Appearance::Light
    } else {
        Appearance::Dark
    };
    set_appearance(value, window, cx);
}

/// Explicit light/dark choices survive system appearance changes.
pub fn follow_system_appearance(window: &mut Window) {
    window
        .observe_window_appearance(|window, cx| apply(Some(window), cx))
        .detach();
}

/// The default accent, the brand orange: CSS `orange`.
pub const ACCENT: u32 = 0xFFA500;

/// The accents offered in Settings › Appearance, the default first. No red:
/// pending cards and usage bars in it would read as errors.
pub const ACCENT_PRESETS: [(&str, u32); 8] = [
    ("Orange", ACCENT),
    ("Pink", 0xE93D82),
    ("Purple", 0x8E4EC6),
    ("Indigo", 0x5B5BD6),
    ("Blue", 0x0090FF),
    ("Teal", 0x12A594),
    ("Green", 0x30A46C),
    ("Graphite", 0x8B8D98),
];

/// The accent chosen in Settings › Appearance, saved as `"#rrggbb"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Accent {
    #[serde(with = "hex_color")]
    pub color: u32,
}
impl Default for Accent {
    fn default() -> Self {
        Self { color: ACCENT }
    }
}
impl Global for Accent {}

impl SettingFile for Accent {
    const FILE: &'static str = "accent.json";
    const WHAT: &'static str = "accent color";
}

impl Accent {
    /// The preset's name, or `None` for a custom color.
    pub fn preset(self) -> Option<&'static str> {
        ACCENT_PRESETS
            .iter()
            .find(|(_, color)| *color == self.color)
            .map(|(name, _)| *name)
    }
}

pub fn accent(cx: &App) -> Accent {
    cx.try_global::<Accent>().copied().unwrap_or_default()
}

/// `rrggbb`, with or without a leading `#`.
pub fn parse_hex(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

pub(super) mod hex_color {
    pub fn serialize<S: serde::Serializer>(color: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("#{color:06x}"))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(d)?;
        super::parse_hex(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("not a #rrggbb color: {text}")))
    }
}

/// The accent and the colors that go with it, in the appearance showing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Brand {
    /// Status that is live: working dots, progress, focus, the send button.
    pub accent: Hsla,
    /// Accent-colored text and icons, readable on the background and on
    /// `accent_soft`.
    pub accent_text: Hsla,
    /// Soft accent fill behind accent text: badges, tokens, icon tiles.
    pub accent_soft: Hsla,
    /// Text and icons on a solid `accent` fill.
    pub on_accent: Hsla,
}

/// One appearance's shades of the accent, as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shades {
    pub(super) accent: u32,
    pub(super) text: u32,
    pub(super) soft: u32,
    pub(super) on_accent: u32,
    /// The pale `primary` button fill at rest, hovered and pressed.
    pub(super) tint: [u32; 3],
    /// Text on `tint`.
    pub(super) tint_text: u32,
    pub(super) link: u32,
    /// Hovered and pressed links.
    pub(super) link_hover: u32,
}

impl Shades {
    fn brand(self) -> Brand {
        Brand {
            accent: rgb(self.accent).into(),
            accent_text: rgb(self.text).into(),
            accent_soft: rgb(self.soft).into(),
            on_accent: rgb(self.on_accent).into(),
        }
    }
}

/// The accent's [`Shades`] in each appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct AccentPalette {
    pub(super) light: Shades,
    pub(super) dark: Shades,
}
impl Global for AccentPalette {}

impl AccentPalette {
    pub(super) fn new(color: u32) -> Self {
        Self {
            light: shades(color, false),
            dark: shades(color, true),
        }
    }
}

pub(super) const LIGHT_BACKGROUND: u32 = 0xFFFFFF;
pub(super) const DARK_BACKGROUND: u32 = 0x1F1F1F;
pub(super) const ON_ACCENT: u32 = 0x1A1100;
/// The least contrast an accent fill keeps with the background: about the
/// default orange's on white.
pub(super) const MIN_FILL_CONTRAST: f32 = 1.9;

/// The default orange's hand-picked shades, as `girard.json` has them.
pub(super) const ORANGE_LIGHT: Shades = Shades {
    accent: ACCENT,
    text: 0x9A5800,
    soft: 0xFFF2DB,
    on_accent: ON_ACCENT,
    tint: [0xFFE6BA, 0xFFDB9C, 0xFFD085],
    tint_text: 0x7A4500,
    link: 0x9A5800,
    link_hover: 0x7A4600,
};
pub(super) const ORANGE_DARK: Shades = Shades {
    accent: ACCENT,
    text: 0xFFB733,
    soft: 0x3A2A0E,
    on_accent: ON_ACCENT,
    tint: [0x45310C, 0x543B0F, 0x614512],
    tint_text: 0xFFC266,
    link: 0xFFB733,
    link_hover: 0xFFC766,
};

pub(super) fn channels(color: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((color >> shift) & 0xFF) as f32)
}

/// `a` moved toward `b` by `t`, in sRGB.
pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (channels(a), channels(b));
    (0..3).fold(0, |color, i| {
        let value = (a[i] + (b[i] - a[i]) * t).round().clamp(0., 255.) as u32;
        color << 8 | value
    })
}

/// WCAG relative luminance.
pub(super) fn luminance(color: u32) -> f32 {
    let [r, g, b] = channels(color).map(|c| {
        let c = c / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio, 1 to 21.
pub(super) fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color` moved toward `toward`, from `start` on, until it has `ratio`
/// with every one of `backgrounds`.
pub(super) fn reach(color: u32, toward: u32, start: f32, ratio: f32, backgrounds: &[u32]) -> u32 {
    let mut t = start;
    loop {
        let shade = mix(color, toward, t);
        if t >= 1. || backgrounds.iter().all(|&b| contrast(shade, b) >= ratio) {
            return shade;
        }
        t = (t + 0.05).min(1.);
    }
}

/// The accent's shades in one appearance. The default orange keeps its
/// hand-picked ones; any other accent first moves away from the background
/// until its fill shows, then has text stepped until it reads on both the
/// background and its soft fill.
pub(super) fn shades(color: u32, dark: bool) -> Shades {
    if color == ACCENT {
        return if dark { ORANGE_DARK } else { ORANGE_LIGHT };
    }
    let (background, toward) = if dark {
        (DARK_BACKGROUND, 0xFFFFFF)
    } else {
        (LIGHT_BACKGROUND, 0x000000)
    };
    let accent = reach(color, toward, 0., MIN_FILL_CONTRAST, &[background]);
    let soft = mix(accent, background, if dark { 0.85 } else { 0.86 });
    let text = reach(
        accent,
        toward,
        if dark { 0.2 } else { 0.4 },
        4.5,
        &[background, soft],
    );
    let tint = if dark {
        [0.82, 0.78, 0.74]
    } else {
        [0.73, 0.6, 0.5]
    }
    .map(|t| mix(accent, background, t));
    let on_accent = if contrast(accent, ON_ACCENT) >= contrast(accent, 0xFFFFFF) {
        ON_ACCENT
    } else {
        0xFFFFFF
    };
    Shades {
        accent,
        text,
        soft,
        on_accent,
        tint,
        tint_text: reach(accent, toward, 0.4, 4.5, &tint),
        link: text,
        link_hover: mix(text, toward, 0.2),
    }
}

/// Why `color` may not work well as the accent, for the settings to say.
pub fn accent_notes(color: u32) -> Vec<&'static str> {
    let mut notes = Vec::new();
    if shades(color, false).accent != color {
        notes.push("Faint on light backgrounds, so it's darkened there.");
    }
    if shades(color, true).accent != color {
        notes.push("Faint on dark backgrounds, so it's lightened there.");
    }
    if near_hue(color, DANGER_HUE, 20.) {
        notes.push("Close to the red of errors, so pending items may read as failures.");
    }
    notes
}

/// The hue of `theme.danger`, in degrees.
pub(super) const DANGER_HUE: f32 = 4.;

/// Whether `color` is a clear hue within `within` degrees of `hue`; grays
/// have none.
pub(super) fn near_hue(color: u32, hue: f32, within: f32) -> bool {
    let hsla = Hsla::from(rgb(color));
    let distance = (hsla.h * 360. - hue).rem_euclid(360.);
    hsla.s > 0.25 && distance.min(360. - distance) < within
}

pub fn brand(cx: &App) -> Brand {
    let palette = cx
        .try_global::<AccentPalette>()
        .copied()
        .unwrap_or_else(|| AccentPalette::new(ACCENT));
    if cx.theme().is_dark() {
        palette.dark.brand()
    } else {
        palette.light.brand()
    }
}

/// The theme colors that follow the accent, and their values in `shades`:
/// focus, selection, sliders, progress, active list and table rows, drag
/// and drop, the pale `primary` buttons, and links. `warning` stays: dark mode shares a
/// value with `link`.
pub(super) fn theme_colors(s: &Shades) -> Vec<(&'static str, String)> {
    let hex = |c: u32| format!("#{c:06x}");
    let mut colors = vec![
        ("selection.background", format!("{}40", hex(s.accent))),
        ("drop_target.background", format!("{}26", hex(s.accent))),
        ("list.active.background", hex(s.soft)),
        ("table.active.background", hex(s.soft)),
        ("link", hex(s.link)),
        ("link.hover", hex(s.link_hover)),
        ("link.active", hex(s.link_hover)),
    ];
    for key in [
        "ring",
        "list.active.border",
        "slider.background",
        "progress.bar.background",
        "table.active.border",
        "drag.border",
    ] {
        colors.push((key, hex(s.accent)));
    }
    for (keys, value) in [
        (
            &[
                "primary.background",
                "button.primary.background",
                "sidebar.primary.background",
            ][..],
            s.tint[0],
        ),
        (
            &[
                "primary.hover.background",
                "button.primary.hover.background",
            ][..],
            s.tint[1],
        ),
        (
            &[
                "primary.active.background",
                "button.primary.active.background",
            ][..],
            s.tint[2],
        ),
        (
            &[
                "primary.foreground",
                "button.primary.foreground",
                "sidebar.primary.foreground",
            ][..],
            s.tint_text,
        ),
    ] {
        colors.extend(keys.iter().map(|key| (*key, hex(value))));
    }
    colors
}

/// Girard's themes in `color` and the zoom in use: the default accent keeps
/// its hand-picked shades, another sets each accent-following key of each
/// theme from that appearance's [`Shades`].
pub(super) fn themes_json(color: u32) -> serde_json::Result<serde_json::Value> {
    let mut set: serde_json::Value = serde_json::from_str(THEMES)?;
    zoom::scale_themes(&mut set);
    if color == ACCENT {
        return Ok(set);
    }
    for theme in set["themes"].as_array_mut().into_iter().flatten() {
        let dark = theme["mode"] == "dark";
        let Some(colors) = theme["colors"].as_object_mut() else {
            continue;
        };
        for (key, value) in theme_colors(&shades(color, dark)) {
            colors.insert(key.to_string(), value.into());
        }
    }
    Ok(set)
}

/// Blue for work in progress, so accent "needs you" states stand out; green
/// when the accent itself is blue.
#[derive(Clone, Copy)]
pub struct Progress {
    /// Text, dark enough to read on `soft`.
    pub text: Hsla,
    /// Soft fill behind `text`: the Kanban "In progress" badge.
    pub soft: Hsla,
}

/// The progress blue's hue, in degrees.
pub(super) const PROGRESS_HUE: f32 = 213.;

/// (text, soft) in light, then in dark.
pub(super) const PROGRESS_BLUE: [(u32, u32); 2] = [(0x1F5FAD, 0xE6EFFB), (0x7DB3FF, 0x142A45)];
pub(super) const PROGRESS_GREEN: [(u32, u32); 2] = [(0x1E7A45, 0xE3F4EA), (0x6FD39A, 0x143524)];

pub(super) fn progress_colors(accent: u32) -> [(u32, u32); 2] {
    if near_hue(accent, PROGRESS_HUE, 35.) {
        PROGRESS_GREEN
    } else {
        PROGRESS_BLUE
    }
}

pub fn progress(cx: &App) -> Progress {
    let [light, dark] = progress_colors(accent(cx).color);
    let (text, soft) = if cx.theme().is_dark() { dark } else { light };
    Progress {
        text: rgb(text).into(),
        soft: rgb(soft).into(),
    }
}

/// Light and dark fills for categories in data views such as the context
/// window grid. The accent stays reserved for live state.
pub(super) const CATEGORY_COLORS: [(u32, u32); 6] = [
    (0x3B6FD8, 0x6E9BFF),
    (0x138A7E, 0x4CC7B8),
    (0x7A52C7, 0xA98BF0),
    (0xC2417A, 0xF07AAE),
    (0x7A7A1E, 0xC4C45A),
    (0x5A6B85, 0x93A3BD),
];

/// The fill for the `ix`th category, repeating after six.
pub fn category_color(ix: usize, cx: &App) -> Hsla {
    let (light, dark) = CATEGORY_COLORS[ix % CATEGORY_COLORS.len()];
    rgb(if cx.theme().is_dark() { dark } else { light }).into()
}
