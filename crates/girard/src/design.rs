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

/// App-owned sizing: component presets depend on rem and do not match Girard's
/// row grid. Explicit height/minimum width also work for icon-only controls.
pub fn button(id: impl Into<ElementId>) -> Button {
    control_size(Button::new(id))
}

/// [`button`]'s sizing, for a button a component builds itself.
pub fn control_size(button: Button) -> Button {
    button.small().h(px(CONTROL)).min_w(px(CONTROL))
}

pub fn compact_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .xsmall()
        .h(px(COMPACT_CONTROL))
        .min_w(px(COMPACT_CONTROL))
}

/// What a [`key_hint`] sits on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyOn {
    /// A primary button.
    Accent,
    /// A secondary button.
    Filled,
    /// A ghost button, or the card itself.
    Plain,
}

/// The key that does what a button does, inside the button.
pub fn key_hint(key: impl Into<SharedString>, on: KeyOn, cx: &App) -> Div {
    let theme = cx.theme();
    let (bg, fg) = match on {
        KeyOn::Accent => (
            theme.primary_foreground.opacity(0.12),
            theme.primary_foreground,
        ),
        KeyOn::Filled => (theme.background, theme.muted_foreground),
        KeyOn::Plain => (theme.muted, theme.muted_foreground),
    };
    div()
        .flex_shrink_0()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .font_family(theme.mono_font_family.clone())
        .text_size(px(10.5))
        .font_medium()
        .line_height(relative(1.3))
        .bg(bg)
        .text_color(fg)
        .child(key.into())
}

/// A destructive menu item, such as Delete: a trash icon and `label` in
/// `danger`, muted like any other item while `disabled`. A `reason` says why
/// it is disabled, as in [`blocked_menu_row`]. Callers attach the click
/// handler.
///
/// gpui-component's items take no color, so the label is a custom element.
/// It still has an accessible name: AccessKit names a menu item from the
/// text inside it when the item sets no label of its own. The label reads
/// the theme as it draws; the icon is set when the menu is built.
pub fn danger_menu_item(
    label: impl Into<SharedString>,
    disabled: bool,
    reason: Option<SharedString>,
    cx: &App,
) -> gpui_kit::component::menu::PopupMenuItem {
    let label = label.into();
    gpui_kit::component::menu::PopupMenuItem::element(move |_, cx| match &reason {
        Some(reason) => blocked_menu_row(label.clone(), reason.clone(), cx).into_any_element(),
        // `flex_1` as a plain item's label, so it lines up with its neighbours.
        None => div()
            .flex_1()
            .when_some(danger_tint(disabled, cx), |d, color| d.text_color(color))
            .child(label.clone())
            .into_any_element(),
    })
    .icon(
        gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Trash)
            .when_some(danger_tint(disabled, cx), |icon, color| {
                icon.text_color(color)
            }),
    )
    .disabled(disabled)
}

/// A disabled menu item's content: `label`, then a muted info icon at the
/// trailing edge, with `reason` in a tooltip while the pointer is on the row.
/// The reason stays out of the menu itself, so a long one can't run past
/// its edge. Use it inside a disabled `PopupMenuItem::element`; the menu
/// mutes the label like any other disabled item.
pub fn blocked_menu_row(label: SharedString, reason: SharedString, cx: &App) -> Stateful<Div> {
    gpui_kit::component::h_flex()
        // Unique within a menu, whose items have distinct labels.
        .id(SharedString::from(format!("blocked-menu-row-{label}")))
        // `flex_1` as a plain item's label, so it lines up with its neighbours.
        .flex_1()
        .gap_3()
        .items_center()
        .justify_between()
        .child(label)
        .child(
            gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Info)
                .xsmall()
                .text_color(cx.theme().muted_foreground),
        )
        .tooltip(multiline_tooltip(reason))
}

/// The color a [`danger_menu_item`] draws in: none while disabled, so the
/// menu mutes it like any other item.
fn danger_tint(disabled: bool, cx: &App) -> Option<Hsla> {
    (!disabled).then(|| cx.theme().danger)
}

/// The step button in a ticket card's status band: the card's fill on the
/// band's tint.
pub fn band_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .xsmall()
        .h(px(24.))
        .px_2()
        .rounded(px(6.))
        .font_semibold()
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.foreground)
                // Not `muted`: that's the Idle band behind it.
                .hover(theme.secondary_hover)
                .active(theme.secondary_active),
        )
        // A custom variant's own colour comes out at 20%.
        .bg(theme.background)
}

/// The gray track of a choice between a few modes; its children are
/// [`segment`]s.
pub fn segmented(cx: &App) -> Div {
    gpui_kit::component::h_flex()
        .h(px(COMPACT_CONTROL))
        .flex_shrink_0()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(8.))
        .bg(cx.theme().sidebar_accent)
}

/// One mode of a [`segmented`] choice: the chosen one is lifted on the
/// background.
pub fn segment(id: impl Into<ElementId>, selected: bool, cx: &App) -> Button {
    let theme = cx.theme();
    let (foreground, fill) = if selected {
        (theme.foreground, theme.background)
    } else {
        (theme.muted_foreground, theme.sidebar_accent)
    };
    segment_in(id, foreground, fill, selected, cx)
}

/// A chosen [`segment`] that changes what happens next, such as plan mode:
/// accent text on the soft accent, like a primary button.
pub fn accent_segment(id: impl Into<ElementId>, cx: &App) -> Button {
    let brand = brand(cx);
    segment_in(id, brand.accent_text, brand.accent_soft, true, cx)
}

pub fn segment_in(
    id: impl Into<ElementId>,
    foreground: Hsla,
    fill: Hsla,
    selected: bool,
    cx: &App,
) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .xsmall()
        .h(px(24.))
        .px_2p5()
        .rounded(px(6.))
        .font_semibold()
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(foreground)
                .hover(if selected {
                    fill
                } else {
                    theme.background.opacity(0.5)
                })
                .active(if selected { fill } else { theme.background }),
        )
        // A custom variant's own colour comes out at 20%.
        .bg(fill)
}

/// A tooltip of `text`'s lines, wrapped at a readable width. A blank line
/// separates groups.
pub fn multiline_tooltip(
    text: impl Into<String>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |window, cx| {
        let lines: Vec<SharedString> = text.lines().map(|l| l.to_string().into()).collect();
        Tooltip::element(move |_, _| {
            v_flex().max_w(px(360.)).children(
                lines
                    .iter()
                    .map(|line| div().min_h(px(8.)).child(line.clone())),
            )
        })
        .build(window, cx)
    }
}

/// One column's stretch of the header band: a single line on the sidebar
/// fill with the hairline under it. Every column header starts from this so
/// the band and its hairline run unbroken across the window.
pub fn header_bar(cx: &App) -> Div {
    let theme = cx.theme();
    gpui_kit::component::h_flex()
        .h(px(HEADER_HEIGHT))
        .flex_shrink_0()
        .items_center()
        .gap_1p5()
        .overflow_hidden()
        .bg(theme.sidebar)
        .border_b_1()
        .border_color(theme.border)
}

/// A round status or legend dot, `size` pixels across, that keeps its size
/// in a row.
pub fn dot(size: f32) -> Div {
    div().size(px(size)).flex_shrink_0().rounded_full()
}

/// A small icon on a soft accent tile, heading a card or dialog.
pub fn icon_tile(icon: impl Into<gpui_kit::component::Icon>, brand: &Brand) -> Div {
    tile(
        brand.accent_soft,
        icon.into().xsmall().text_color(brand.accent_text),
    )
}

/// The tile `icon_tile` draws, with any fill and content, such as a spinner
/// while a card waits.
pub fn tile(fill: Hsla, content: impl IntoElement) -> Div {
    div()
        .size(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(fill)
        .child(content)
}

/// Adds a checked item to `menu` for each `(value, label)` of `choices`,
/// checked when it is `selected`; picking one calls `pick` on `view` with
/// its value.
pub fn choice_menu<V: 'static, T: PartialEq + Clone + 'static>(
    mut menu: PopupMenu,
    choices: impl IntoIterator<Item = (T, impl Into<SharedString>)>,
    selected: &T,
    view: &WeakEntity<V>,
    pick: impl Fn(&mut V, T, &mut Window, &mut Context<V>) + 'static,
) -> PopupMenu {
    let pick = std::rc::Rc::new(pick);
    for (value, label) in choices {
        let (view, pick) = (view.clone(), pick.clone());
        let checked = value == *selected;
        menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
            move |_, window, cx| {
                view.update(cx, |this, cx| pick(this, value.clone(), window, cx))
                    .ok();
            },
        ));
    }
    menu
}

/// Off is the theme's gray track; on is the accent, not the pale `primary`
/// tint the component defaults to.
pub fn switch(id: impl Into<ElementId>, cx: &App) -> Switch {
    Switch::new(id).color(brand(cx).accent)
}

/// Scale fixed layout dimensions onto the 4px grid. Hairlines and measured
/// content/drag bounds must not pass through this conversion.
pub fn layout_px(base: f32) -> Pixels {
    px((base * 1.1 / 4.).round() * 4.)
}

const THEMES: &str = include_str!("../assets/themes/girard.json");
const LIGHT: &str = "Girard Light";
const DARK: &str = "Girard Dark";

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
fn install_themes(color: u32, cx: &mut App) {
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
fn reload_themes(window: &mut Window, cx: &mut App) {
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

fn apply(window: Option<&mut Window>, cx: &mut App) {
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

mod hex_color {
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
struct Shades {
    accent: u32,
    text: u32,
    soft: u32,
    on_accent: u32,
    /// The pale `primary` button fill at rest, hovered and pressed.
    tint: [u32; 3],
    /// Text on `tint`.
    tint_text: u32,
    link: u32,
    /// Hovered and pressed links.
    link_hover: u32,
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
struct AccentPalette {
    light: Shades,
    dark: Shades,
}
impl Global for AccentPalette {}

impl AccentPalette {
    fn new(color: u32) -> Self {
        Self {
            light: shades(color, false),
            dark: shades(color, true),
        }
    }
}

const LIGHT_BACKGROUND: u32 = 0xFFFFFF;
const DARK_BACKGROUND: u32 = 0x1F1F1F;
const ON_ACCENT: u32 = 0x1A1100;
/// The least contrast an accent fill keeps with the background: about the
/// default orange's on white.
const MIN_FILL_CONTRAST: f32 = 1.9;

/// The default orange's hand-picked shades, as `girard.json` has them.
const ORANGE_LIGHT: Shades = Shades {
    accent: ACCENT,
    text: 0x9A5800,
    soft: 0xFFF2DB,
    on_accent: ON_ACCENT,
    tint: [0xFFE6BA, 0xFFDB9C, 0xFFD085],
    tint_text: 0x7A4500,
    link: 0x9A5800,
    link_hover: 0x7A4600,
};
const ORANGE_DARK: Shades = Shades {
    accent: ACCENT,
    text: 0xFFB733,
    soft: 0x3A2A0E,
    on_accent: ON_ACCENT,
    tint: [0x45310C, 0x543B0F, 0x614512],
    tint_text: 0xFFC266,
    link: 0xFFB733,
    link_hover: 0xFFC766,
};

fn channels(color: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((color >> shift) & 0xFF) as f32)
}

/// `a` moved toward `b` by `t`, in sRGB.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let (a, b) = (channels(a), channels(b));
    (0..3).fold(0, |color, i| {
        let value = (a[i] + (b[i] - a[i]) * t).round().clamp(0., 255.) as u32;
        color << 8 | value
    })
}

/// WCAG relative luminance.
fn luminance(color: u32) -> f32 {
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
fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color` moved toward `toward`, from `start` on, until it has `ratio`
/// with every one of `backgrounds`.
fn reach(color: u32, toward: u32, start: f32, ratio: f32, backgrounds: &[u32]) -> u32 {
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
fn shades(color: u32, dark: bool) -> Shades {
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
const DANGER_HUE: f32 = 4.;

/// Whether `color` is a clear hue within `within` degrees of `hue`; grays
/// have none.
fn near_hue(color: u32, hue: f32, within: f32) -> bool {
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
fn theme_colors(s: &Shades) -> Vec<(&'static str, String)> {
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
fn themes_json(color: u32) -> serde_json::Result<serde_json::Value> {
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
const PROGRESS_HUE: f32 = 213.;

/// (text, soft) in light, then in dark.
const PROGRESS_BLUE: [(u32, u32); 2] = [(0x1F5FAD, 0xE6EFFB), (0x7DB3FF, 0x142A45)];
const PROGRESS_GREEN: [(u32, u32); 2] = [(0x1E7A45, 0xE3F4EA), (0x6FD39A, 0x143524)];

fn progress_colors(accent: u32) -> [(u32, u32); 2] {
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
const CATEGORY_COLORS: [(u32, u32); 6] = [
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

/// How often a [`stepped_spinner`]'s view redraws to turn it.
pub const SPINNER_STEP: std::time::Duration = std::time::Duration::from_millis(80);

/// A small spinner turned by the wall clock rather than an animation. An
/// animation redraws its view and every view above it each frame; this one
/// turns only when its view redraws, which the view does every
/// [`SPINNER_STEP`] while it shows one.
pub fn stepped_spinner(color: Hsla) -> gpui_kit::component::Icon {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    // One turn per 0.8 s, as the animated spinner.
    let turn = (START.elapsed().as_secs_f32() / 0.8).fract();
    gpui_kit::component::Icon::new(gpui_kit::component::IconName::Loader)
        .xsmall()
        .text_color(color)
        .rotate(percentage(turn))
}

/// How long the working label's highlight takes to sweep across it.
const SHIMMER_SWEEP: f32 = 2.;
/// Half the highlight's width, as a share of the label's.
const SHIMMER_SPREAD: f32 = 0.3;

/// `text` with a highlight sweeping across it in `highlight` over `base`,
/// moved by the wall clock like a [`stepped_spinner`]: it steps only when
/// its view redraws, every [`SPINNER_STEP`] while the view shows a spinner,
/// rather than asking for a frame every frame. Still, under reduced motion.
pub fn stepped_shimmer(
    text: impl Into<SharedString>,
    base: Hsla,
    highlight: Hsla,
    cx: &App,
) -> StyledText {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    let text = text.into();
    if cx.reduce_motion() {
        let all = 0..text.len();
        return StyledText::new(text).with_highlights([(all, HighlightStyle::color(highlight))]);
    }
    let phase = (START.elapsed().as_secs_f32() / SHIMMER_SWEEP).fract();
    let chars = text.char_indices().collect::<Vec<_>>();
    let weights = shimmer_weights(chars.len(), phase);
    let runs = chars
        .iter()
        .zip(weights)
        .map(|(&(at, c), lit)| {
            let color = base.blend(highlight.opacity(lit));
            (at..at + c.len_utf8(), HighlightStyle::color(color))
        })
        .collect::<Vec<_>>();
    StyledText::new(text).with_highlights(runs)
}

/// How lit each of `len` characters is, from 0 to 1, with the highlight
/// `phase` of the way through its sweep. It enters from before the first
/// character and leaves past the last, softening toward its edges.
fn shimmer_weights(len: usize, phase: f32) -> Vec<f32> {
    let center = -SHIMMER_SPREAD + phase * (1. + 2. * SHIMMER_SPREAD);
    (0..len)
        .map(|ix| {
            let at = (ix as f32 + 0.5) / len as f32;
            let near = (1. - (at - center).abs() / SHIMMER_SPREAD).clamp(0., 1.);
            near * near * (3. - 2. * near)
        })
        .collect()
}

/// The ring of what waits for the user: it differs from the spinner and the
/// dots in shape, not just color.
pub fn waiting_ring(cx: &App) -> Div {
    div()
        .size(px(7.))
        .rounded_full()
        .border_1()
        .border_color(brand(cx).accent)
}

/// A [`stepped_spinner`] in a view of its own, `size` across when given, so
/// turning it redraws only it and not the view it sits in.
pub struct SpinnerView {
    size: Option<Pixels>,
    ticker: SpinTicker,
}

impl SpinnerView {
    pub fn new(size: Option<Pixels>) -> Self {
        Self {
            size,
            ticker: SpinTicker::default(),
        }
    }
}

impl Render for SpinnerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ticker.spin(true, cx);
        let spinner = stepped_spinner(brand(cx).accent);
        match self.size {
            Some(size) => spinner.size(size),
            None => spinner,
        }
    }
}

/// Redraws a view [`SPINNER_STEP`] after each drawing that shows a
/// [`stepped_spinner`]. Only the view's render arms it, so it stops by itself
/// once the view isn't drawn, and a slow frame only delays the next step,
/// whose angle comes from the clock anyway.
#[derive(Default)]
pub struct SpinTicker {
    step: Option<gpui_kit::Task<()>>,
    /// A step is pending; cleared when it fires.
    pending: std::rc::Rc<std::cell::Cell<bool>>,
}

impl SpinTicker {
    /// Call from the view's render with whether it shows a spinner.
    pub fn spin<V: 'static>(&mut self, spinning: bool, cx: &mut Context<V>) {
        if !spinning {
            self.step = None;
            self.pending.set(false);
        } else if !self.pending.replace(true) {
            let pending = self.pending.clone();
            self.step = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(SPINNER_STEP).await;
                pending.set(false);
                view.update(cx, |_, cx| cx.notify()).ok();
            }));
        }
    }

    /// A step is pending.
    #[cfg(test)]
    pub fn armed(&self) -> bool {
        self.pending.get()
    }
}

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
