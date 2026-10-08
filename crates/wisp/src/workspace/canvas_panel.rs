//! The canvas: a collapsible right-hand panel of tool tabs, kept per project.

use gpui_kit::component::{
    button::Button,
    tab::{Tab, TabBar},
};

use super::*;
use crate::canvas::{self, CanvasTabs, CanvasTool};

/// The payload a canvas edge drag carries; the handle itself is the
/// affordance, so it draws nothing.
#[derive(Clone)]
pub(super) struct CanvasResize;

impl Render for CanvasResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// Width of the grab band at the canvas's leading edge: the handle's 1px
/// line plus its 4px inner padding.
const RESIZE_BAND: f32 = 5.;

/// Where a canvas drag to `width` px from the window's right edge lands;
/// `None` hides the canvas.
fn dragged_canvas_width(width: f32) -> Option<f32> {
    (width >= design::CANVAS_MIN_WIDTH / 2.)
        .then(|| width.clamp(design::CANVAS_MIN_WIDTH, design::CANVAS_MAX_WIDTH))
}

/// The header button that shows or hides the canvas.
pub(super) fn canvas_toggle_button(open: bool) -> Button {
    let label = if open { "Hide canvas" } else { "Show canvas" };
    crate::design::compact_button("canvas-toggle")
        .icon(if open {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        })
        .small()
        .ghost()
        .accessibility_label(label)
        .tooltip_with_action(label, &crate::ToggleCanvas, None)
}

impl Workspace {
    /// Whose tabs the canvas shows: the visible board's or session's project,
    /// else the assistant or session itself.
    fn canvas_scope(&self, cx: &App) -> Option<String> {
        if let Some(id) = self
            .settings
            .active_board
            .as_ref()
            .filter(|id| self.project(id).is_some())
        {
            return Some(id.clone());
        }
        let session = self.active.as_ref()?.read(cx);
        let record = &session.record;
        Some(match (&record.project_id, &record.assistant_id) {
            (Some(project), _) => project.clone(),
            (None, Some(assistant)) => format!("assistant:{assistant}"),
            (None, None) => format!("session:{}", session.id()),
        })
    }

    fn canvas_width(&self) -> f32 {
        self.settings
            .canvas_width
            .unwrap_or(design::CANVAS_WIDTH)
            .clamp(design::CANVAS_MIN_WIDTH, design::CANVAS_MAX_WIDTH)
    }

    pub fn toggle_canvas(&mut self, cx: &mut Context<Self>) {
        self.settings.canvas_open = !self.settings.canvas_open;
        self.save_settings();
        cx.notify();
    }

    /// Follows an edge drag to `width` px from the window's right edge,
    /// hiding the canvas when narrow; saved on drop.
    pub(super) fn resize_canvas(
        &mut self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx.active_drag_cursor_style() != Some(CursorStyle::ResizeLeftRight) {
            cx.set_active_drag_cursor_style(CursorStyle::ResizeLeftRight, window);
        }
        let (open, width) = match dragged_canvas_width(width) {
            Some(width) => (true, Some(width)),
            None => (false, self.settings.canvas_width),
        };
        if (open, width) != (self.settings.canvas_open, self.settings.canvas_width) {
            self.settings.canvas_open = open;
            self.settings.canvas_width = width;
            cx.notify();
        }
    }

    fn reset_canvas_width(&mut self, cx: &mut Context<Self>) {
        self.settings.canvas_width = None;
        self.save_settings();
        cx.notify();
    }

    /// Changes the tabs of the current scope; empty scopes are forgotten.
    fn update_canvas_tabs(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut CanvasTabs)) {
        let Some(scope) = self.canvas_scope(cx) else {
            return;
        };
        let tabs = self.settings.canvas_tabs.entry(scope.clone()).or_default();
        f(tabs);
        if tabs.tabs.is_empty() {
            self.settings.canvas_tabs.remove(&scope);
        }
        self.save_settings();
        cx.notify();
    }

    /// Forgets the canvas tabs of a removed project, assistant or session.
    pub(super) fn forget_canvas_tabs(&mut self, scope: &str) {
        if self.settings.canvas_tabs.remove(scope).is_some() {
            self.save_settings();
        }
    }

    /// The draggable leading edge; a double-click restores the default width.
    fn canvas_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        // The handle occludes, so its ancestors never see the double-click;
        // listen at the window instead, within the handle's band.
        let reset = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase.bubble()
                        && event.button == MouseButton::Left
                        && event.click_count == 2
                        && bounds.contains(&event.position)
                    {
                        workspace
                            .update(cx, |this, cx| this.reset_canvas_width(cx))
                            .ok();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .h_full()
        .w(px(RESIZE_BAND));
        div().child(reset).child(
            base::resize_handle("canvas-resize", Axis::Horizontal)
                .with_appearance(gpui_kit::component::resize_handle_appearance())
                .inside(base::HandleEdge::Leading)
                .on_drag(CanvasResize, |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| CanvasResize)
                }),
        )
    }

    pub(super) fn canvas_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        canvas_toggle_button(self.settings.canvas_open)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_canvas(cx)))
    }

    fn add_tab_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        crate::design::compact_button("canvas-add-tab")
            .icon(Lucide::Plus)
            .small()
            .ghost()
            .accessibility_label("Add tab")
            .tooltip("Add tab")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for tool in CanvasTool::ALL {
                    let workspace = workspace.clone();
                    menu = menu.item(PopupMenuItem::new(tool.label()).icon(tool.icon()).on_click(
                        move |_, _, cx| {
                            workspace
                                .update(cx, |this, cx| {
                                    this.update_canvas_tabs(cx, |tabs| {
                                        tabs.add(tool);
                                    })
                                })
                                .ok();
                        },
                    ));
                }
                menu
            })
    }

    pub(super) fn render_canvas(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings.canvas_open {
            return None;
        }
        let scope = self.canvas_scope(cx)?;
        let theme = cx.theme().clone();
        let tabs = self
            .settings
            .canvas_tabs
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        let active = tabs.active_tab().cloned();
        let selected = active
            .as_ref()
            .and_then(|a| tabs.tabs.iter().position(|t| t.id == a.id))
            .unwrap_or(0);
        let ids: Vec<String> = tabs.tabs.iter().map(|t| t.id.clone()).collect();

        // The bar is the header: its hairline lines up with the main header's,
        // and the tabs sit on it.
        let header = TabBar::new("canvas-tabs")
            .underline()
            .h(px(design::HEADER_HEIGHT))
            .items_end()
            .px_2()
            .selected_index(selected)
            .children(tabs.tabs.iter().map(|tab| {
                let id = tab.id.clone();
                Tab::new()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(tab.tool.icon().small())
                            .child(tab.tool.label()),
                    )
                    .suffix(
                        crate::design::button(SharedString::from(format!("canvas-close-{id}")))
                            .icon(Lucide::X)
                            .xsmall()
                            .ghost()
                            .accessibility_label("Close tab")
                            .tooltip("Close tab")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.update_canvas_tabs(cx, |tabs| tabs.close(&id));
                            })),
                    )
            }))
            .suffix(div().pb_1().child(self.add_tab_button(cx)))
            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(id) = ids.get(*ix) {
                    this.update_canvas_tabs(cx, |tabs| tabs.select(id));
                }
            }));

        let body =
            match active {
                Some(tab) => canvas::placeholder(tab.tool, cx),
                None => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No tabs open"),
                    )
                    .child(h_flex().flex_wrap().justify_center().gap_2().children(
                        CanvasTool::ALL.map(|tool| {
                            crate::design::button(SharedString::from(format!(
                                "canvas-empty-{}",
                                tool.label()
                            )))
                            .icon(tool.icon())
                            .label(tool.label())
                            .small()
                            .secondary()
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.update_canvas_tabs(cx, |tabs| {
                                        tabs.add(tool);
                                    })
                                },
                            ))
                        }),
                    ))
                    .into_any_element(),
            };

        Some(
            v_flex()
                .relative()
                .w(px(self.canvas_width()))
                .h_full()
                .flex_shrink_0()
                .border_l_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(header)
                .child(body)
                .child(self.canvas_resize_handle(cx))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn dragged_width_clamps_and_hides() {
        assert_eq!(dragged_canvas_width(100.), None);
        assert_eq!(dragged_canvas_width(200.), Some(design::CANVAS_MIN_WIDTH));
        assert_eq!(dragged_canvas_width(500.), Some(500.));
        assert_eq!(dragged_canvas_width(1200.), Some(design::CANVAS_MAX_WIDTH));
    }
}
