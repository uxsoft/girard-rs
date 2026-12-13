//! The Appearance section: the theme as pictures of the app, and the accent,
//! a preset or any hex color, shown on the controls it colors.

use crate::design::px;
use gpui_kit::component::progress::Progress;

use super::*;
use crate::design::{self, ACCENT, ACCENT_PRESETS, Appearance};

const APPEARANCES: [(&str, Appearance); 3] = [
    ("System", Appearance::System),
    ("Light", Appearance::Light),
    ("Dark", Appearance::Dark),
];

/// A swatch's color circle, inside the ring that marks it chosen.
const SWATCH: f32 = 24.;

/// A miniature of the app in light or dark: sidebar, transcript, composer.
/// The colors are the themes' own (assets/themes/girard.json).
fn miniature(dark: bool, accent: Hsla) -> Div {
    let (background, sidebar, line) = if dark {
        (rgb(0x1F1F1F), rgb(0x171717), rgb(0x3A3A3A))
    } else {
        (rgb(0xFFFFFF), rgb(0xF4F4F4), rgb(0xDDDDDD))
    };
    let bar = |width: f32, height: f32| div().h(px(height)).w(px(width)).rounded_full().bg(line);
    h_flex()
        .size_full()
        .bg(background)
        .child(
            v_flex()
                .w(px(30.))
                .h_full()
                .p_1p5()
                .gap_1()
                .bg(sidebar)
                .child(div().h(px(4.)).w(px(16.)).rounded_full().bg(accent))
                .child(bar(18., 4.))
                .child(bar(18., 4.)),
        )
        .child(
            v_flex()
                .flex_1()
                .p_2()
                .gap_1()
                .child(bar(48., 5.))
                .child(bar(64., 5.))
                .child(bar(36., 5.))
                .child(div().flex_1())
                .child(
                    div()
                        .h(px(12.))
                        .w_full()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(line),
                ),
        )
}

/// The page's status line: the accent, then the theme.
pub(super) fn status(cx: &App) -> String {
    let accent = design::accent(cx);
    let name = match accent.preset() {
        Some(name) => name.to_string(),
        None => format!("Custom #{:06X}", accent.color),
    };
    let theme = match design::preference(cx) {
        Appearance::System => "follows the system",
        Appearance::Light => "Light theme",
        Appearance::Dark => "Dark theme",
    };
    format!("{name} accent · {theme}")
}

/// How long typing pauses before the hex field's color is saved, so a
/// color typed digit by digit applies once rather than at every valid step.
const HEX_SETTLE: std::time::Duration = std::time::Duration::from_millis(400);

/// The custom accent's hex field, and whether Custom is picked: it is
/// picked before a color that differs from the presets is typed.
pub(super) struct AccentForm {
    hex: Entity<InputState>,
    custom: bool,
    /// Saves the typed color once typing settles.
    pending: Option<Task<()>>,
    _subscription: Subscription,
}

impl AccentForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsDialog>) -> Self {
        let accent = design::accent(cx);
        let hex = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ff6b35")
                .default_value(format!("{:06x}", accent.color))
        });
        // A valid color saves once typing settles, or at once on Enter or
        // leaving the field.
        let changed =
            cx.subscribe_in(
                &hex,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.accent.pending = Some(cx.spawn_in(window, async move |this, cx| {
                            cx.background_executor().timer(HEX_SETTLE).await;
                            this.update_in(cx, |this, window, cx| this.commit_hex(window, cx))
                                .ok();
                        }));
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_hex(window, cx),
                    InputEvent::Focus => {}
                },
            );
        Self {
            hex,
            custom: accent.preset().is_none(),
            pending: None,
            _subscription: changed,
        }
    }

    /// Shows `color` in the hex field.
    fn show(&self, color: u32, window: &mut Window, cx: &mut App) {
        self.hex.update(cx, |input, cx| {
            input.set_value(format!("{color:06x}"), window, cx)
        });
    }
}

impl SettingsDialog {
    /// Types `hex` into the custom color's field, as the keyboard would.
    #[cfg(test)]
    pub(crate) fn preview_accent_hex(
        &mut self,
        hex: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hex = hex.to_owned();
        self.accent
            .hex
            .update(cx, |input, cx| input.replace_all(hex, window, cx));
    }

    /// Makes `color` the accent, from a swatch or Reset.
    fn pick(&mut self, color: u32, custom: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.accent.custom = custom;
        self.accent.pending = None;
        if color != design::accent(cx).color {
            design::set_accent(color, window, cx);
        }
        self.accent.show(color, window, cx);
        cx.notify();
    }

    /// Saves the hex field's color, when it is one.
    fn commit_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.accent.pending = None;
        let typed = self.accent.hex.read(cx).value();
        if let Some(color) = design::parse_hex(&typed)
            && color != design::accent(cx).color
        {
            design::set_accent(color, window, cx);
            cx.notify();
        }
    }

    pub(super) fn render_appearance(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let heading = |title: &'static str| div().text_sm().font_medium().child(title);
        let current = design::preference(cx);
        let brand = design::brand(cx);
        let accent = design::accent(cx);
        let custom = self.accent.custom || accent.preset().is_none();

        let appearance =
            h_flex()
                .gap_3()
                .children(APPEARANCES.into_iter().map(|(label, value)| {
                    let selected = current == value;
                    let picture = match value {
                        Appearance::System => h_flex()
                            .size_full()
                            .child(
                                div()
                                    .w_1_2()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(miniature(false, brand.accent)),
                            )
                            .child(
                                div()
                                    .w_1_2()
                                    .h_full()
                                    .overflow_hidden()
                                    .child(miniature(true, brand.accent)),
                            ),
                        Appearance::Light => miniature(false, brand.accent),
                        Appearance::Dark => miniature(true, brand.accent),
                    };
                    Button::new(label)
                        .ghost()
                        .p_1()
                        .h_auto()
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .w(px(132.))
                                        .h(px(84.))
                                        .rounded(theme.radius)
                                        .overflow_hidden()
                                        .border_2()
                                        .border_color(if selected {
                                            brand.accent
                                        } else {
                                            theme.border
                                        })
                                        .child(picture),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .when(selected, |d| d.font_medium())
                                        .when(!selected, |d| d.text_color(theme.muted_foreground))
                                        .child(label),
                                ),
                        )
                        .on_click(cx.listener(move |_, _, window, cx| {
                            design::set_appearance(value, window, cx);
                            cx.notify();
                        }))
                }));

        // A color circle in a ring of its own color when chosen, the ring
        // set off from it by a gap of background.
        let swatch = |id: SharedString, tip: &'static str, ring: Option<Hsla>, fill: Div| {
            Button::new(id)
                .ghost()
                .p_0()
                .size(px(SWATCH + 8.))
                .rounded_full()
                .tooltip(tip)
                .child(
                    div()
                        .size_full()
                        .p(px(2.))
                        .rounded_full()
                        .border_2()
                        .border_color(ring.unwrap_or(transparent_black()))
                        .child(fill.size(px(SWATCH)).rounded_full()),
                )
        };
        let presets = ACCENT_PRESETS.into_iter().map(|(name, color)| {
            let fill = Hsla::from(rgb(color));
            let chosen = !custom && accent.color == color;
            swatch(
                SharedString::from(format!("accent-{}", name.to_lowercase())),
                name,
                chosen.then_some(fill),
                div()
                    .bg(fill)
                    .border_1()
                    .border_color(theme.foreground.opacity(0.08)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.pick(color, false, window, cx)))
        });
        let custom_swatch = swatch(
            "accent-custom".into(),
            "Custom",
            custom.then_some(brand.accent),
            div()
                .flex()
                .items_center()
                .justify_center()
                .when(custom, |d| d.bg(brand.accent).text_color(brand.on_accent))
                .when(!custom, |d| {
                    d.bg(theme.secondary)
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.muted_foreground)
                })
                .child(Icon::new(gpui_kit::assets::IconName::Pipette).xsmall()),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.pick(design::accent(cx).color, true, window, cx);
            this.accent
                .hex
                .update(cx, |input, cx| input.focus(window, cx));
        }));
        let swatches = h_flex()
            .gap_1p5()
            .children(presets)
            .child(div().mx_1().w(px(1.)).h(px(20.)).bg(theme.border))
            .child(custom_swatch);

        let typed = self.accent.hex.read(cx).value();
        let invalid = !typed.trim().is_empty() && design::parse_hex(&typed).is_none();
        let hex_row = h_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Hex"),
            )
            .child(
                div().id("accent-hex").w(design::layout_px(120.)).child(
                    Input::new(&self.accent.hex)
                        .prefix(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("#"),
                        )
                        .font_family(theme.mono_font_family.clone())
                        .small(),
                ),
            )
            .child(
                design::button("accent-reset")
                    .label("Reset to Orange")
                    .small()
                    .ghost()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.pick(ACCENT, false, window, cx)),
                    ),
            )
            .when(invalid, |row| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child("Six hex digits, like ff6b35"),
                )
            });

        let accent_section = v_flex()
            .gap_3()
            .child(heading("Accent color"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Used for highlights, focus rings, selection, switches and progress."),
            )
            .child(swatches)
            .when(custom, |d| {
                d.child(hex_row)
                    .children(design::accent_notes(accent.color).into_iter().map(|note| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(note)
                    }))
            });

        v_flex()
            .gap_6()
            .child(v_flex().gap_3().child(heading("Theme")).child(appearance))
            .child(accent_section)
            .child(
                v_flex()
                    .gap_3()
                    .child(heading("Preview"))
                    .child(self.render_accent_preview(theme, cx)),
            )
            .into_any_element()
    }

    /// The controls the accent colors, as they will look.
    fn render_accent_preview(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let brand = design::brand(cx);
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_5()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                Button::new("preview-primary")
                    .primary()
                    .small()
                    .label("New session"),
            )
            .child(
                div()
                    .size(px(design::CONTROL))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(brand.accent)
                    .text_color(brand.on_accent)
                    .child(Icon::new(IconName::ArrowUp).small()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(design::switch("preview-switch", cx).checked(true).small())
                    .child("Notify"),
            )
            .child(
                Checkbox::new("preview-checkbox")
                    .checked(true)
                    .label("Checked"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(brand.accent_text)
                    .child("~/projects $"),
            )
            .child(
                h_flex()
                    .text_sm()
                    .child("Some\u{a0}")
                    .child(div().bg(theme.selection).child("selected text")),
            )
            .child(
                div()
                    .w(px(120.))
                    .child(Progress::new("preview-progress").value(62.)),
            )
    }
}
