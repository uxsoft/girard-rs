//! The "are you sure?" alert: the question, what it affects as a short list
//! with icons, an optional checkbox, and Cancel beside the red action. No ✕
//! and no title bar; Enter confirms, Esc cancels. A notice is the same alert
//! with a single OK, for telling why something can't be done.

use crate::design::px;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The alert's width, before the UI scale.
const WIDTH: f32 = 400.;

/// One thing the action affects.
pub(crate) type Item = (Lucide, String);

/// The items as shown, which the opener may change while it's open (to fill
/// in what took a moment to find out).
pub(crate) type Items = Rc<RefCell<Vec<Item>>>;

pub(crate) struct Confirm {
    pub title: String,
    pub items: Vec<Item>,
    /// A checkbox under the items, and whether it's checked; the opener
    /// reads it when the action runs.
    pub option: Option<(String, Rc<Cell<bool>>)>,
    /// Adds "This can't be undone." in red.
    pub irreversible: bool,
    pub ok: &'static str,
    pub cancel: &'static str,
    /// Only the OK button, in the primary color.
    pub notice: bool,
}

impl Confirm {
    /// A question whose red button says `ok`, beside Cancel.
    pub fn new(title: impl Into<String>, ok: &'static str) -> Self {
        Self {
            title: title.into(),
            items: Vec::new(),
            option: None,
            irreversible: false,
            ok,
            cancel: "Cancel",
            notice: false,
        }
    }

    /// Tells `title` with a single OK button, which only closes it.
    pub fn notice(title: impl Into<String>) -> Self {
        Self {
            notice: true,
            ..Self::new(title, "OK")
        }
    }

    pub fn item(mut self, icon: Lucide, text: impl Into<String>) -> Self {
        self.items.push((icon, text.into()));
        self
    }

    /// Adds a checkbox labelled `label` that sets `checked`.
    pub fn option(mut self, label: impl Into<String>, checked: Rc<Cell<bool>>) -> Self {
        self.option = Some((label.into(), checked));
        self
    }

    pub fn irreversible(mut self) -> Self {
        self.irreversible = true;
        self
    }

    pub fn cancel(mut self, cancel: &'static str) -> Self {
        self.cancel = cancel;
        self
    }

    /// Opens it; `on_ok` runs on Enter or the red button, and the alert
    /// closes when it returns true.
    pub fn open(
        self,
        window: &mut Window,
        cx: &mut App,
        on_ok: impl Fn(&mut Window, &mut App) -> bool + 'static,
    ) -> Items {
        let Confirm {
            title,
            items,
            option,
            irreversible,
            ok,
            cancel,
            notice,
        } = self;
        let items: Items = Rc::new(RefCell::new(items));
        let on_ok = Rc::new(on_ok);
        let shown = items.clone();
        // gpui-kit's alert host, with this body and footer.
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let theme = cx.theme().clone();
            let (enter, click) = (on_ok.clone(), on_ok.clone());
            alert
                .width(crate::design::layout_px(WIDTH))
                .title(title.clone())
                .on_ok(move |_, window, cx| enter(window, cx))
                .child(
                    v_flex()
                        .gap_1()
                        .children(shown.borrow().iter().map(|(icon, text)| {
                            h_flex()
                                .items_start()
                                .gap_2()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(div().pt(px(3.)).child(Icon::new(*icon).xsmall()))
                                .child(div().flex_1().min_w_0().child(text.clone()))
                        }))
                        .when_some(option.clone(), |d, (label, checked)| {
                            d.child(
                                div().pt_2().child(
                                    Checkbox::new("confirm-option")
                                        .label(label)
                                        .checked(checked.get())
                                        .on_click(move |on: &bool, window, _| {
                                            checked.set(*on);
                                            window.refresh();
                                        }),
                                ),
                            )
                        })
                        .when(irreversible, |d| {
                            d.child(
                                div()
                                    .pt_2()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child("This can't be undone."),
                            )
                        }),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .when(!notice, |d| {
                            d.child(
                                crate::design::button("confirm-cancel")
                                    .label(cancel)
                                    .ghost()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                        })
                        .child(
                            crate::design::button("confirm-ok")
                                .label(ok)
                                .with_variant(if notice {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Danger
                                })
                                .on_click(move |_, window, cx| {
                                    if click(window, cx) {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                )
        });
        items
    }
}

/// Asks whether to drop the edits `what` names, and closes the dialog
/// under the alert when the user agrees.
pub(crate) fn discard_changes(what: &str, window: &mut Window, cx: &mut App) {
    Confirm::new("Discard changes?", "Discard")
        .item(Lucide::FileText, what)
        .cancel("Keep editing")
        .open(window, cx, |window, cx| {
            // Close this alert and the dialog under it.
            window.close_dialog(cx);
            window.close_dialog(cx);
            false
        });
}

#[cfg(test)]
mod tests {
    use super::Confirm;
    use gpui_kit::assets::IconName as Lucide;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Context, IntoElement, Render, TestAppContext, Window, div};
    use std::{cell::Cell, rc::Rc};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui_kit::test]
    fn enter_and_the_button_confirm_and_cancel_closes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        let confirmed = Rc::new(Cell::new(0));
        let open = |cx: &mut gpui_kit::VisualTestContext| {
            let confirmed = confirmed.clone();
            cx.update(|window, cx| {
                Confirm::new("Delete “Notes”?", "Delete")
                    .item(Lucide::MessageSquare, "Its chat history")
                    .irreversible()
                    .open(window, cx, move |_, _| {
                        confirmed.set(confirmed.get() + 1);
                        true
                    });
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.render_frame(cx));
        };

        open(cx);
        cx.update(|window, cx| {
            assert_eq!(window.find("confirm-ok").label(), Some("Delete"));
            window.click("confirm-cancel", cx);
            assert!(!window.has_active_dialog(cx));
        });
        assert_eq!(confirmed.get(), 0);

        open(cx);
        cx.update(|window, cx| window.click("confirm-ok", cx));
        cx.run_until_parked();
        assert_eq!(confirmed.get(), 1);
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));

        open(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(confirmed.get(), 2);
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn a_notice_has_only_ok(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            Confirm::notice("“Node” is in use")
                .item(Lucide::Bot, "Code Reviewer")
                .open(window, cx, |_, _| true);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        cx.update(|window, cx| {
            assert_eq!(window.find("confirm-ok").label(), Some("OK"));
            assert!(window.try_find("confirm-cancel").is_none());
            window.click("confirm-ok", cx);
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn the_option_is_read_when_confirming(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| Host);
            gpui_kit::base::Root::new(view, window, cx)
        });
        let checked = Rc::new(Cell::new(false));
        let seen = Rc::new(Cell::new(None));
        cx.update(|window, cx| {
            let (checked, seen) = (checked.clone(), seen.clone());
            Confirm::new("Remove “Notes”?", "Remove")
                .option("Also move these files to the Trash", checked.clone())
                .open(window, cx, move |_, _| {
                    seen.set(Some(checked.get()));
                    true
                });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));

        cx.update(|window, cx| window.click("confirm-option", cx));
        cx.run_until_parked();
        assert!(checked.get());
        cx.update(|window, cx| window.render_frame(cx));
        cx.update(|window, cx| window.click("confirm-ok", cx));
        cx.run_until_parked();
        assert_eq!(seen.get(), Some(true));
    }

    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/confirm-ui-test"]
    fn confirm_ui_preview() {
        use crate::assets::Assets;
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::{HeadlessAppContext, px, size};
        use std::sync::Arc;

        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/confirm-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
                Theme::change(mode, None, cx);
            });
            let handle = cx
                .open_window(size(px(720.), px(400.)), |window, cx| {
                    let host = cx.new(|_| Host);
                    cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                Confirm::new("Delete “Fix the login redirect”?", "Delete")
                    .item(Lucide::MessageSquare, "Its session and chat history")
                    .item(Lucide::FolderGit2, "The worktree, with 3 uncommitted files")
                    .item(Lucide::GitBranch, "Local branch girard/fix-login")
                    .item(Lucide::Github, "Closes issue #42 as not planned")
                    .option("Also close the pull request", Rc::new(Cell::new(true)))
                    .irreversible()
                    .open(window, cx, |_, _| true);
            })
            .unwrap();
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("confirm-{appearance}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.close_dialog(cx);
                Confirm::notice("“Node and Rust” is in use")
                    .item(Lucide::Bot, "Code Reviewer")
                    .item(Lucide::Bot, "Docs Writer")
                    .item(Lucide::Info, "Pick another sandbox for them first.")
                    .open(window, cx, |_, _| true);
            })
            .unwrap();
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(std::time::Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("notice-{appearance}.png")))
                .unwrap();
        }
    }
}
