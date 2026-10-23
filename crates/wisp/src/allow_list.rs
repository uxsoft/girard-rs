//! A checklist of what something may use, with an "All" switch: the Wisp
//! tools, MCP servers and skills an agent preset allows, or the global skills
//! an assistant uses. `None` allows everything, including what is added later.

use std::collections::BTreeSet;

use gpui_kit::component::{
    Disableable as _, Sizable as _, StyledExt as _, Theme, checkbox::Checkbox, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// A row of the checklist.
pub struct Item {
    /// What checking the row allows: a tool, a group's tools, a server or a skill.
    pub ids: Vec<String>,
    pub label: String,
    pub detail: Option<String>,
    /// Why it is off regardless of the list.
    pub note: Option<&'static str>,
    pub indented: bool,
}

/// What the checklist shows, beside its rows.
pub struct AllowList<'a> {
    /// Prefixes the element ids, like `agent`.
    pub id: &'static str,
    /// Names the list in element ids, like `skills`.
    pub key: &'static str,
    pub title: &'static str,
    pub all_label: &'static str,
    pub list: &'a Option<BTreeSet<String>>,
    /// Shown instead of the rows when there are none.
    pub empty: &'static str,
    pub disabled: bool,
}

pub fn render<V: 'static>(
    list: AllowList<'_>,
    items: Vec<Item>,
    theme: &Theme,
    cx: &mut Context<V>,
    on_all: impl Fn(&mut V, bool, &mut Window, &mut Context<V>) + 'static,
    on_items: impl Fn(&mut V, Vec<String>, bool, &mut Window, &mut Context<V>) + Clone + 'static,
) -> AnyElement {
    let AllowList {
        id,
        key,
        title,
        all_label,
        list,
        empty,
        disabled,
    } = list;
    let all = list.is_none();
    let header = h_flex()
        .gap_3()
        .justify_between()
        .child(div().text_sm().font_medium().child(title))
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(all_label),
                )
                .child(
                    crate::design::switch(SharedString::from(format!("{id}-all-{key}")))
                        .checked(all)
                        .small()
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                            on_all(this, *checked, window, cx)
                        })),
                ),
        );
    let body = list.as_ref().map(|list| {
        if items.is_empty() {
            return div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(empty)
                .into_any_element();
        }
        v_flex()
            .gap_1p5()
            .children(items.into_iter().enumerate().map(
                |(
                    ix,
                    Item {
                        ids,
                        label,
                        detail,
                        note,
                        indented,
                    },
                )| {
                    let checked = ids.iter().all(|id| list.contains(id));
                    let muted = note.is_some();
                    h_flex()
                        .gap_2()
                        .when(indented, |d| d.pl_6())
                        .child(
                            Checkbox::new(SharedString::from(format!("{id}-{key}-{ix}")))
                                .checked(checked)
                                .disabled(disabled)
                                .label(label)
                                .when(muted, |c| c.text_color(theme.muted_foreground))
                                .on_click({
                                    let on_items = on_items.clone();
                                    cx.listener(move |this, on: &bool, window, cx| {
                                        on_items(this, ids.clone(), *on, window, cx)
                                    })
                                }),
                        )
                        .when_some(detail, |d, detail| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(detail),
                            )
                        })
                        .when_some(note, |d, note| {
                            d.child(
                                div()
                                    .text_xs()
                                    .italic()
                                    .text_color(theme.muted_foreground)
                                    .child(note),
                            )
                        })
                },
            ))
            .into_any_element()
    });
    v_flex()
        .gap_2()
        .pt_2()
        .border_t_1()
        .border_color(theme.border)
        .child(header)
        .children(body)
        .into_any_element()
}
