//! The browser tab: a URL bar over the page, with the page's dialogs and
//! context menu drawn by Girard.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{self, Input, InputEvent, InputState},
    menu::{PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_web::{ContextMenu, DialogKind, FileChooser, JsDialog, WebView, WebViewEvent};

use super::{
    BrowserBack, BrowserCopy, BrowserCut, BrowserFocusUrl, BrowserForward, BrowserPaste,
    BrowserReload, CONTEXT, Owner, PAGE_CONTEXT,
};

pub enum BrowserViewEvent {
    /// The page's title or URL changed.
    Changed,
}

/// What the tab shows: a new page, or one already open.
pub enum Open {
    Url(String),
    Page(Entity<WebView>),
}

struct Dialog {
    message: String,
    kind: DialogKind,
    prompt: Option<Entity<InputState>>,
}

pub struct BrowserView {
    scope: String,
    owner: Option<String>,
    owner_label: Option<SharedString>,
    page: Entity<WebView>,
    url: String,
    url_input: Entity<InputState>,
    dialog: Option<Dialog>,
    menu: Option<(Point<Pixels>, Entity<PopupMenu>, Subscription)>,
    crashed: bool,
    /// Where the page area was last laid out.
    page_bounds: Option<Bounds<Pixels>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BrowserViewEvent> for BrowserView {}

impl Focusable for BrowserView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.page.focus_handle(cx)
    }
}

impl BrowserView {
    /// A tab of `scope` showing `open`, for `owner` (an agent session, or
    /// the user when `None`).
    pub fn new(
        scope: String,
        owner: Option<String>,
        owner_label: Option<SharedString>,
        open: Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = super::hub::hub(cx);
        let page = match open {
            Open::Page(page) => page,
            Open::Url(url) => {
                let owner = match &owner {
                    Some(session) => Owner::Session(session.clone()),
                    None => Owner::User,
                };
                hub.update(cx, |hub, cx| hub.open(&scope, &url, owner, cx))
            }
        };
        let url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search or enter address"));
        let url = page.read(cx).url();
        let mut view = Self {
            scope,
            owner,
            owner_label,
            page: page.clone(),
            url: String::new(),
            url_input: url_input.clone(),
            dialog: None,
            menu: None,
            crashed: false,
            page_bounds: None,
            _subscriptions: vec![
                cx.subscribe_in(
                    &url_input,
                    window,
                    |this, _, event: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter { .. } = event {
                            this.submit_url(window, cx);
                        }
                    },
                ),
                cx.subscribe_in(&page, window, Self::page_event),
            ],
        };
        view.show_url(url, window, cx);
        view
    }

    /// The page's title, if it has one.
    pub fn title(&self, cx: &App) -> Option<String> {
        Some(self.page.read(cx).title()).filter(|t| !t.trim().is_empty())
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn page(&self) -> &Entity<WebView> {
        &self.page
    }

    /// Where the page's top-left corner is drawn in the window.
    #[cfg(test)]
    pub fn page_origin(&self) -> Option<Point<Pixels>> {
        self.page_bounds.map(|b| b.origin)
    }

    pub fn focus_url(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.url_input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    fn page_event(
        &mut self,
        page: &Entity<WebView>,
        event: &WebViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WebViewEvent::UrlChanged => {
                let url = page.read(cx).url();
                self.show_url(url, window, cx);
                self.crashed = false;
            }
            WebViewEvent::TitleChanged => cx.emit(BrowserViewEvent::Changed),
            WebViewEvent::JsDialog(dialog) => self.show_dialog(dialog, window, cx),
            WebViewEvent::JsDialogClosed => self.dialog = None,
            WebViewEvent::FileChooser(chooser) => self.choose_files(chooser, cx),
            WebViewEvent::ContextMenu(menu) => self.show_menu(menu, window, cx),
            WebViewEvent::Crashed => self.crashed = true,
            _ => {}
        }
        cx.notify();
    }

    fn show_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if url.is_empty() || url == self.url {
            return;
        }
        self.url = url.clone();
        let editing = self.url_input.read(cx).focus_handle(cx).is_focused(window);
        if !editing {
            let shown = if url == "about:blank" {
                String::new()
            } else {
                url
            };
            self.url_input
                .update(cx, |input, cx| input.set_value(shown, window, cx));
        }
        cx.emit(BrowserViewEvent::Changed);
    }

    fn show_dialog(&mut self, dialog: &JsDialog, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = (dialog.kind == DialogKind::Prompt).then(|| {
            let default = dialog.default_text.clone();
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(default, window, cx);
                state
            })
        });
        self.dialog = Some(Dialog {
            message: dialog.message.clone(),
            kind: dialog.kind.clone(),
            prompt,
        });
    }

    fn answer_dialog(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        let text = dialog
            .prompt
            .as_ref()
            .map(|p| p.read(cx).value().to_string());
        self.page
            .update(cx, |page, _| page.answer_dialog(accept, text.as_deref()));
        cx.notify();
    }

    fn choose_files(&mut self, chooser: &FileChooser, cx: &mut Context<Self>) {
        let page = self.page.downgrade();
        if chooser.save {
            let dir = chooser
                .default_path
                .as_ref()
                .and_then(|p| p.parent().map(Into::into))
                .or_else(dirs::download_dir)
                .unwrap_or_default();
            let name = chooser
                .default_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned());
            let path = cx.prompt_for_new_path(&dir, name.as_deref());
            cx.spawn(async move |_, cx| {
                let chosen = path.await.ok().and_then(Result::ok).flatten();
                page.update(cx, |page, _| page.choose_files(chosen.map(|p| vec![p])))
                    .ok();
            })
            .detach();
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !chooser.folder,
            directories: chooser.folder,
            multiple: chooser.multiple,
            prompt: None,
        });
        cx.spawn(async move |_, cx| {
            let chosen = paths.await.ok().and_then(Result::ok).flatten();
            page.update(cx, |page, _| page.choose_files(chosen)).ok();
        })
        .detach();
    }

    fn show_menu(&mut self, menu: &ContextMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.page_bounds else {
            return;
        };
        let position = bounds.origin + menu.position;
        let page = self.page.downgrade();
        let view = cx.entity().downgrade();
        let menu = menu.clone();
        let page_url = self.url.clone();
        let popup = PopupMenu::build(window, cx, move |popup, _, _| {
            let act = |label: &'static str, enabled: bool, f: fn(&WebView, &mut App)| {
                let page = page.clone();
                PopupMenuItem::new(label)
                    .disabled(!enabled)
                    .on_click(move |_, _, cx| {
                        page.update(cx, |page, cx| f(page, cx)).ok();
                    })
            };
            let mut popup = popup;
            if let Some(link) = menu.link_url.clone() {
                let view = view.clone();
                let open = link.clone();
                popup = popup
                    .item(PopupMenuItem::new("Open link in new tab").on_click(
                        move |_, window, cx| {
                            view.update(cx, |view, cx| {
                                view.open_in_new_tab(open.clone(), window, cx)
                            })
                            .ok();
                        },
                    ))
                    .when(super::opens_externally(&link), |popup| {
                        let link = link.clone();
                        popup.item(
                            PopupMenuItem::new("Open link in default browser")
                                .on_click(move |_, _, _| crate::launch::open_url(&link)),
                        )
                    })
                    .item(
                        PopupMenuItem::new("Copy link address").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                        }),
                    )
                    .separator();
            }
            if menu.editable {
                popup = popup
                    .item(act("Undo", menu.can_undo, |page: &WebView, _: &mut App| {
                        page.undo()
                    }))
                    .item(act("Redo", menu.can_redo, |page: &WebView, _: &mut App| {
                        page.redo()
                    }))
                    .separator()
                    .item(act("Cut", menu.can_cut, WebView::cut))
                    .item(act("Copy", menu.can_copy, WebView::copy))
                    .item(act("Paste", menu.can_paste, WebView::paste_from_clipboard))
                    .separator()
                    .item(act(
                        "Select all",
                        menu.can_select_all,
                        |page: &WebView, _: &mut App| page.select_all(),
                    ));
            } else {
                if !menu.selection_text.is_empty() {
                    popup = popup.item(act("Copy", true, WebView::copy)).separator();
                }
                popup = popup
                    .item(act("Back", true, |page: &WebView, _: &mut App| {
                        page.go_back()
                    }))
                    .item(act("Forward", true, |page: &WebView, _: &mut App| {
                        page.go_forward()
                    }))
                    .item(act("Reload", true, |page: &WebView, _: &mut App| {
                        page.reload()
                    }))
                    .when(super::opens_externally(&page_url), |popup| {
                        let page_url = page_url.clone();
                        popup.item(
                            PopupMenuItem::new("Open page in default browser")
                                .on_click(move |_, _, _| crate::launch::open_url(&page_url)),
                        )
                    })
                    .separator()
                    .item(act("Select all", true, |page: &WebView, _: &mut App| {
                        page.select_all()
                    }));
            }
            popup
        });
        popup.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&popup, window, |this, _, _: &DismissEvent, _, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((position, popup, dismissed));
    }

    /// Opens `url` in a new browser tab of this tab's scope.
    fn open_in_new_tab(&mut self, url: String, _window: &mut Window, cx: &mut Context<Self>) {
        let hub = super::hub::hub(cx);
        let scope = self.scope.clone();
        let owner = match &self.owner {
            Some(session) => Owner::Session(session.clone()),
            None => Owner::User,
        };
        let page = hub.update(cx, |hub, cx| hub.open(&scope, &url, owner.clone(), cx));
        hub.update(cx, |_, cx| {
            cx.emit(super::hub::HubEvent::Opened {
                scope,
                page,
                url,
                owner: match owner {
                    Owner::Session(session) => Some(session),
                    Owner::User => None,
                },
            })
        });
    }

    fn submit_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.url_input.read(cx).value().to_string();
        let Some(url) = super::url_for_input(&text) else {
            return;
        };
        self.navigate(url, window, cx);
    }

    /// Opens `url` in the page.
    pub fn navigate(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.page.focus_handle(cx), cx);
        self.crashed = false;
        self.page.update(cx, |page, _| page.load_url(&url));
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.crashed = false;
        self.page.read(cx).reload();
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page.read(cx);
        let (back, forward, loading, open) = (
            page.can_go_back(),
            page.can_go_forward(),
            page.is_loading(),
            page.error().is_none() && !page.is_closed(),
        );
        let theme = cx.theme();
        h_flex()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                crate::design::compact_button("browser-back")
                    .icon(Lucide::ArrowLeft)
                    .ghost()
                    .disabled(!back)
                    .accessibility_label("Back")
                    .tooltip("Back")
                    .on_click(cx.listener(|this, _, _, cx| this.page.read(cx).go_back())),
            )
            .child(
                crate::design::compact_button("browser-forward")
                    .icon(Lucide::ArrowRight)
                    .ghost()
                    .disabled(!forward)
                    .accessibility_label("Forward")
                    .tooltip("Forward")
                    .on_click(cx.listener(|this, _, _, cx| this.page.read(cx).go_forward())),
            )
            .child(if loading {
                crate::design::compact_button("browser-stop")
                    .icon(Lucide::X)
                    .ghost()
                    .accessibility_label("Stop")
                    .tooltip("Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.page.read(cx).stop()))
            } else {
                crate::design::compact_button("browser-reload")
                    .icon(Lucide::RotateCw)
                    .ghost()
                    .disabled(!open)
                    .accessibility_label("Reload")
                    .tooltip("Reload")
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.url_input).small()),
            )
            .child(
                crate::design::compact_button("browser-open-external")
                    .icon(Lucide::ExternalLink)
                    .ghost()
                    .disabled(!super::opens_externally(&self.url))
                    .accessibility_label("Open in default browser")
                    .tooltip("Open in default browser")
                    .on_click(cx.listener(|this, _, _, _| crate::launch::open_url(&this.url))),
            )
            .when_some(self.owner_label.clone(), |bar, label| {
                bar.child(
                    div()
                        .id("browser-owner")
                        .px_1()
                        .text_color(theme.muted_foreground)
                        .child(gpui_kit::component::Icon::new(Lucide::Bot).small())
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(format!("Opened by {label}"))
                                .build(window, cx)
                        }),
                )
            })
    }

    fn dialog_bar(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let cancellable = dialog.kind != DialogKind::Alert;
        v_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .child(div().text_sm().child(if dialog.message.is_empty() {
                "This page asks you to confirm.".to_string()
            } else {
                dialog.message.clone()
            }))
            .when_some(dialog.prompt.clone(), |bar, prompt| {
                bar.child(Input::new(&prompt).small())
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(cancellable, |row| {
                        row.child(
                            crate::design::button("browser-dialog-cancel")
                                .label("Cancel")
                                .ghost()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.answer_dialog(false, cx)),
                                ),
                        )
                    })
                    .child(
                        crate::design::button("browser-dialog-ok")
                            .label("OK")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.answer_dialog(true, cx))),
                    ),
            )
    }

    /// The page area when the page can't be shown.
    fn notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let error = self.page.read(cx).error().map(str::to_string);
        if !self.crashed && error.is_none() {
            return None;
        }
        let theme = cx.theme().clone();
        let body = v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .bg(theme.background)
            .text_sm()
            .text_color(theme.muted_foreground);
        Some(match error {
            Some(error) => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("The browser couldn't start"),
                )
                .child(div().text_xs().text_center().child(error))
                .into_any_element(),
            None => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("This page crashed"),
                )
                .child(
                    crate::design::button("browser-crashed-reload")
                        .label("Reload")
                        .secondary()
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
                .into_any_element(),
        })
    }
}

impl Render for BrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        let entity = cx.entity();
        // The page itself draws nothing here: Chromium's output shows
        // through the window's background (gpui_web::HoleBackground).
        let page = match self.notice(cx) {
            Some(notice) => notice,
            None => div()
                .id("browser-page")
                .key_context(PAGE_CONTEXT)
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .on_action(cx.listener(|this, _: &BrowserCopy, _, cx| {
                    this.page.update(cx, |page, cx| page.copy(cx))
                }))
                .on_action(cx.listener(|this, _: &BrowserCut, _, cx| {
                    this.page.update(cx, |page, cx| page.cut(cx))
                }))
                .on_action(cx.listener(|this, _: &BrowserPaste, _, cx| {
                    this.page
                        .update(cx, |page, cx| page.paste_from_clipboard(cx))
                }))
                // The Edit menu's items, which macOS sends for Cmd+C/X/V.
                .on_action(cx.listener(|this, _: &input::Copy, _, cx| {
                    this.page.update(cx, |page, cx| page.copy(cx))
                }))
                .on_action(cx.listener(|this, _: &input::Cut, _, cx| {
                    this.page.update(cx, |page, cx| page.cut(cx))
                }))
                .on_action(cx.listener(|this, _: &input::Paste, _, cx| {
                    this.page
                        .update(cx, |page, cx| page.paste_from_clipboard(cx))
                }))
                .on_action(cx.listener(|this, _: &input::Undo, _, cx| this.page.read(cx).undo()))
                .on_action(cx.listener(|this, _: &input::Redo, _, cx| this.page.read(cx).redo()))
                .on_action(
                    cx.listener(|this, _: &input::SelectAll, _, cx| {
                        this.page.read(cx).select_all()
                    }),
                )
                .on_action(cx.listener(|this, _: &BrowserBack, _, cx| this.page.read(cx).go_back()))
                .on_action(
                    cx.listener(|this, _: &BrowserForward, _, cx| this.page.read(cx).go_forward()),
                )
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            entity.update(cx, |view, _| view.page_bounds = Some(bounds))
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .child(self.page.clone())
                .into_any_element(),
        };
        let dialog = self
            .dialog
            .as_ref()
            .map(|d| self.dialog_bar(d, cx).into_any_element());
        let menu = self.menu.as_ref().map(|(position, menu, _)| {
            deferred(anchored().position(*position).child(menu.clone())).with_priority(1)
        });
        v_flex()
            .id("browser")
            .key_context(CONTEXT)
            .flex_1()
            .size_full()
            .min_h_0()
            .on_action(
                cx.listener(|this, _: &BrowserFocusUrl, window, cx| this.focus_url(window, cx)),
            )
            .on_action(cx.listener(|this, _: &BrowserReload, _, cx| this.reload(cx)))
            .child(self.toolbar(cx))
            .children(dialog)
            .child(page)
            .children(menu)
    }
}
