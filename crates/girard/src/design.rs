//! Girard's design language (see DESIGN.md): the light and dark themes the
//! components read, and the brand orange, which the theme has no slot for.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode, ThemeRegistry};
use gpui_kit::component::{
    Sizable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    switch::Switch,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::store::SettingFile;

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
/// Height of the strip under a ticket conversation's header.
pub const TICKET_STRIP_HEIGHT: f32 = 40.;
pub const FOOTER_ICON: f32 = 20.;
pub const ROW_ICON: f32 = 16.;
pub const CONTENT_WIDTH: f32 = 948.;
pub const BOARD_COLUMN: f32 = 272.;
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

/// A destructive menu item, such as Delete: a trash icon and `label` in
/// `danger`, muted like any other item while `disabled`. Callers attach the
/// click handler.
///
/// gpui-component's items take no color, so the label is a custom element.
/// It still has an accessible name: AccessKit names a menu item from the
/// text inside it when the item sets no label of its own. The label reads
/// the theme as it draws; the icon is set when the menu is built.
pub fn danger_menu_item(
    label: impl Into<SharedString>,
    disabled: bool,
    cx: &App,
) -> gpui_kit::component::menu::PopupMenuItem {
    let label = label.into();
    gpui_kit::component::menu::PopupMenuItem::element(move |_, cx| {
        // `flex_1` as a plain item's label, so it lines up with its neighbours.
        div()
            .flex_1()
            .when_some(danger_tint(disabled, cx), |d, color| d.text_color(color))
            .child(label.clone())
    })
    .icon(
        gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Trash)
            .when_some(danger_tint(disabled, cx), |icon, color| {
                icon.text_color(color)
            }),
    )
    .disabled(disabled)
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
    Button::new(id)
        .xsmall()
        .h(px(24.))
        .px_2p5()
        .rounded(px(6.))
        .font_semibold()
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(foreground)
                .hover(theme.background.opacity(if selected { 1. } else { 0.5 }))
                .active(theme.background),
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

/// Off is the theme's gray track; on is the brand orange, not the pale
/// `primary` tint the component defaults to.
pub fn switch(id: impl Into<ElementId>) -> Switch {
    Switch::new(id).color(rgb(ACCENT))
}

/// Scale fixed layout dimensions onto the 4px grid. Hairlines and measured
/// content/drag bounds must not pass through this conversion.
pub fn layout_px(base: f32) -> Pixels {
    px((base * 1.1 / 4.).round() * 4.)
}

const THEMES: &str = include_str!("../assets/themes/girard.json");
const LIGHT: &str = "Girard Light";
const DARK: &str = "Girard Dark";

/// Registers the Girard themes and applies the saved appearance preference.
/// Call after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    if let Err(err) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEMES) {
        tracing::error!("Girard themes: {err:#}");
    }
    let themes = ThemeRegistry::global(cx).themes();
    let (light, dark) = (themes.get(LIGHT).cloned(), themes.get(DARK).cloned());
    if let Some(theme) = light {
        Theme::global_mut(cx).light_theme = theme;
    }
    if let Some(theme) = dark {
        Theme::global_mut(cx).dark_theme = theme;
    }
    cx.set_global(Appearance::load());
    apply(None, cx);
    // Tests see each change settled at once; those about motion, and the
    // benches, turn it back on.
    #[cfg(test)]
    cx.set_reduce_motion(true);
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

/// Blue for work in progress, so orange "needs you" states stand out.
#[derive(Clone, Copy)]
pub struct Progress {
    /// Blue text, dark enough to read on `soft`.
    pub text: Hsla,
    /// Soft blue fill behind `text`: the Kanban "In progress" badge.
    pub soft: Hsla,
}

pub fn progress(cx: &App) -> Progress {
    let dark = cx.theme().is_dark();
    Progress {
        text: rgb(if dark { 0x7DB3FF } else { 0x1F5FAD }).into(),
        soft: rgb(if dark { 0x142A45 } else { 0xE6EFFB }).into(),
    }
}

/// Light and dark fills for categories in data views such as the context
/// window grid. Orange stays reserved for live state.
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

/// A headless app for screenshot previews: real text and GPU rendering, with
/// Girard's themes in `mode`.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn preview_cx(mode: ThemeMode) -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        std::sync::Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        std::sync::Arc::new(crate::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        init(cx);
        Theme::change(mode, None, cx);
    });
    cx
}

/// The directory a preview saves its screenshots to, `target/<name>`.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn preview_output(name: &str) -> std::path::PathBuf {
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(name);
    std::fs::create_dir_all(&output).unwrap();
    output
}

#[cfg(test)]
mod tests {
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
