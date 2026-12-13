//! The General tab's terminal font: a searchable list of the installed
//! monospace families, and a size.

use gpui_kit::component::{
    IndexPath,
    combobox::{Combobox, ComboboxState},
    input::{MaskPattern, NumberInput},
    searchable_list::{SearchableListItem, SearchableVec},
};

use super::*;
use crate::canvas::terminal::font::{self, TerminalFont};

/// A command and its output in the chosen font, then the characters that
/// tell fonts apart.
const SAMPLE: [&str; 3] = [
    "cargo test",
    "test result: ok. 42 passed; 0 failed",
    "0O 1lI {}[] => != ->",
];

type FontList = SearchableVec<FontChoice>;

/// An entry of the font list.
#[derive(Clone)]
pub(super) struct FontChoice {
    /// `None` is the theme's monospace font.
    family: Option<SharedString>,
    title: SharedString,
}

impl SearchableListItem for FontChoice {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }

    /// Each family in its own typeface.
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .when_some(self.family.clone(), |d, family| d.font_family(family))
            .child(self.title.clone())
    }
}

/// The default entry, then `families`, plus the saved family when the list
/// lacks it (it is still being probed) so the picker can name it.
fn choices(
    theme_family: &SharedString,
    families: &[SharedString],
    saved: Option<&str>,
) -> Vec<FontChoice> {
    let mut choices = vec![FontChoice {
        family: None,
        title: format!("Default ({theme_family})").into(),
    }];
    choices.extend(families.iter().map(|family| FontChoice {
        family: Some(family.clone()),
        title: family.clone(),
    }));
    if let Some(saved) = saved
        && !families.iter().any(|family| family == saved)
    {
        let saved = SharedString::from(saved.to_owned());
        choices.push(FontChoice {
            family: Some(saved.clone()),
            title: saved,
        });
    }
    choices
}

fn format_size(size: Pixels) -> String {
    crate::design::units(size).round().to_string()
}

/// A size the settings accept, from the size field's text.
fn parse_size(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|size| (font::MIN_SIZE..=font::MAX_SIZE).contains(size))
}

pub(super) struct TerminalFontForm {
    font: Entity<ComboboxState<FontList>>,
    size: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    /// Lists the monospace families, which loads every installed font.
    _families: Task<()>,
}

impl TerminalFontForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsDialog>) -> Self {
        let saved = font::preference(cx).family;
        let list = choices(&cx.theme().mono_font_family, &[], saved.as_deref());
        let selected = list
            .iter()
            .position(|choice| choice.family.as_deref() == saved.as_deref())
            .map(|ix| IndexPath::default().row(ix));
        let font_state = cx.new(|cx| {
            ComboboxState::new(
                SearchableVec::new(list),
                selected.into_iter().collect(),
                window,
                cx,
            )
            .searchable(true)
        });
        let (_, size) = font::resolved(cx);
        let size_state = cx.new(|cx| {
            InputState::new(window, cx)
                .mask_pattern(MaskPattern::Number {
                    separator: None,
                    fraction: Some(0),
                })
                .step(1.)
                .min(font::MIN_SIZE.into())
                .max(font::MAX_SIZE.into())
                .default_value(format_size(size))
        });
        // Observed rather than subscribed: a pick made with the keyboard is
        // committed when the menu closes, without a `ComboboxEvent::Change`.
        let font_changed = cx.observe_in(&font_state, window, |_, state, window, cx| {
            let Some(family) = state.read(cx).selected_value() else {
                return;
            };
            let current = font::preference(cx);
            let family = family.as_ref().map(ToString::to_string);
            if family != current.family {
                font::set(TerminalFont { family, ..current }, window, cx);
                cx.notify();
            }
        });
        let size_changed = cx.subscribe_in(
            &size_state,
            window,
            |_, input, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event
                    && let Some(size) = parse_size(&input.read(cx).value())
                {
                    let value = TerminalFont {
                        size: Some(size),
                        ..font::preference(cx)
                    };
                    font::set(value, window, cx);
                    cx.notify();
                }
            },
        );
        let text_system = cx.text_system().clone();
        let families = cx.spawn_in(window, async move |this, cx| {
            let families = cx
                .background_spawn(async move { font::monospace_families(&text_system) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.terminal.set_families(families, window, cx)
            })
            .ok();
        });
        Self {
            font: font_state,
            size: size_state,
            _subscriptions: vec![font_changed, size_changed],
            _families: families,
        }
    }

    fn set_families(&self, families: &[SharedString], window: &mut Window, cx: &mut App) {
        let saved = font::preference(cx).family;
        let list = choices(&cx.theme().mono_font_family, families, saved.as_deref());
        self.font.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(list), window, cx);
            state.set_selected_values(&[saved.map(SharedString::from)], window, cx);
        });
    }

    /// Shows the setting after it changed elsewhere than in the controls.
    fn sync(&self, window: &mut Window, cx: &mut App) {
        let saved = font::preference(cx).family;
        let (_, size) = font::resolved(cx);
        self.font.update(cx, |state, cx| {
            state.set_selected_values(&[saved.map(SharedString::from)], window, cx)
        });
        self.size.update(cx, |input, cx| {
            input.set_value(format_size(size), window, cx)
        });
    }
}

impl SettingsDialog {
    pub(super) fn render_terminal_font(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (family, size) = font::resolved(cx);
        let custom = font::preference(cx) != TerminalFont::default();
        let brand = crate::design::brand(cx);
        v_flex()
            .gap_3()
            .child(div().text_sm().font_medium().child("Terminal"))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("terminal-font")
                            .w(crate::design::layout_px(260.))
                            .child(
                                Combobox::new(&self.terminal.font)
                                    .search_placeholder("Search fonts")
                                    .small(),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-font-size")
                            .w(crate::design::layout_px(120.))
                            .child(
                                NumberInput::new(&self.terminal.size)
                                    .suffix(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child("px"),
                                    )
                                    .small(),
                            ),
                    )
                    .when(custom, |row| {
                        row.child(
                            crate::design::button("terminal-font-reset")
                                .label("Reset")
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    font::set(TerminalFont::default(), window, cx);
                                    this.terminal.sync(window, cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // Looks like the terminal it styles.
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_0p5()
                    .rounded(theme.radius)
                    .bg(theme.sidebar)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(family)
                    .text_size(size)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().text_color(brand.accent_text).child("~/projects $"))
                            .child(SAMPLE[0]),
                    )
                    .children(
                        SAMPLE[1..]
                            .iter()
                            .map(|line| div().text_color(theme.muted_foreground).child(*line)),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{FontChoice, choices, format_size, parse_size};
    use gpui_kit::{SharedString, px};

    #[test]
    fn choices_start_with_the_default_and_keep_the_saved_family() {
        let theme = SharedString::from("Menlo");
        let titles = |choices: Vec<FontChoice>| {
            choices
                .into_iter()
                .map(|c| (c.family, c.title))
                .collect::<Vec<_>>()
        };
        let families = ["Menlo".into(), "Monaco".into()];
        assert_eq!(
            titles(choices(&theme, &families, Some("Monaco"))),
            [
                (None, "Default (Menlo)".into()),
                (Some("Menlo".into()), "Menlo".into()),
                (Some("Monaco".into()), "Monaco".into()),
            ]
        );
        assert_eq!(
            titles(choices(&theme, &[], Some("Monaco"))),
            [
                (None, "Default (Menlo)".into()),
                (Some("Monaco".into()), "Monaco".into()),
            ]
        );
    }

    #[test]
    fn sizes_outside_the_range_are_not_taken() {
        assert_eq!(parse_size(" 14 "), Some(14.));
        assert_eq!(parse_size("8"), Some(8.));
        assert_eq!(parse_size("1"), None);
        assert_eq!(parse_size("33"), None);
        assert_eq!(parse_size(""), None);
        assert_eq!(format_size(px(13.)), "13");
    }
}
