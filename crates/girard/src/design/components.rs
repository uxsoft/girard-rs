//! The controls Girard builds from gpui_kit's components.

use super::*;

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
pub(super) fn danger_tint(disabled: bool, cx: &App) -> Option<Hsla> {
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
