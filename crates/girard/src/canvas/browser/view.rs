//! The browser tab: a URL bar over the page, with the page's dialogs and
//! context menu drawn by Girard, and the page's DevTools docked under it.

use crate::design::px;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _,
    button::ButtonVariants as _,
    h_flex,
    input::{self, Input, InputEvent, InputState},
    menu::{PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_web::{ContextMenu, DialogKind, FileChooser, JsDialog, MediaKind, WebView, WebViewEvent};

use super::{
    BrowserBack, BrowserCopy, BrowserCut, BrowserFocusUrl, BrowserForward, BrowserPaste,
    BrowserReload, BrowserToggleDevTools, CONTEXT, Owner, PAGE_CONTEXT,
};

/// The least either the page or its DevTools is squeezed to.
const MIN_PANE: f32 = 120.;
/// DevTools' share of the page area until the divider is dragged.
const DEVTOOLS_SHARE: f32 = 0.4;
/// How much of a selection the context menu's search item quotes.
const SEARCH_LABEL_CHARS: usize = 30;

pub enum BrowserViewEvent {
    /// The page's title or URL changed.
    Changed,
}

/// What the tab shows: a new page, or one already open.
pub enum Open {
    Url(String),
    Page(Entity<WebView>),
}

/// The payload of a drag on the divider above DevTools.
#[derive(Clone)]
struct DevToolsDrag;

impl Render for DevToolsDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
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
    /// Whether Try again found the engine can't start in this run.
    retry_failed: bool,
    /// Where the page area was last laid out.
    page_bounds: Option<Bounds<Pixels>>,
    /// The page's DevTools, docked under it, and their name with
    /// [`super::devtools`].
    devtools: Option<(Entity<WebView>, String, Subscription)>,
    /// DevTools are on their way, to inspect this point once there.
    devtools_opening: Option<Option<super::devtools::Point>>,
    devtools_bounds: Option<Bounds<Pixels>>,
    /// DevTools' height once the divider is dragged.
    devtools_height: Option<Pixels>,
    /// Where the page and DevTools together were last laid out.
    area_bounds: Option<Bounds<Pixels>>,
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
            retry_failed: false,
            page_bounds: None,
            devtools: None,
            devtools_opening: None,
            devtools_bounds: None,
            devtools_height: None,
            area_bounds: None,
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
        // The hub keeps the DevTools page; it goes with the tab, however the
        // tab goes.
        cx.on_release(|this, cx| this.close_devtools(cx)).detach();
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

    /// The page's DevTools, while they're docked.
    #[cfg(test)]
    pub fn devtools(&self) -> Option<&Entity<WebView>> {
        self.devtools.as_ref().map(|(devtools, _, _)| devtools)
    }

    /// Where the page's top-left corner is drawn in the window.
    #[cfg(test)]
    pub fn page_origin(&self) -> Option<Point<Pixels>> {
        self.page_bounds.map(|b| b.origin)
    }

    /// Whether the page's context menu is open.
    #[cfg(test)]
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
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
            WebViewEvent::ContextMenu(menu) => self.show_menu(menu, page.clone(), window, cx),
            WebViewEvent::Crashed => self.crashed = true,
            _ => {}
        }
        cx.notify();
    }

    fn dock_devtools(
        &mut self,
        devtools: Entity<WebView>,
        token: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(&devtools, window, |this, devtools, event, window, cx| {
            match event {
                WebViewEvent::ContextMenu(menu) => {
                    this.show_menu(menu, devtools.clone(), window, cx)
                }
                WebViewEvent::Closed => {
                    this.close_devtools(cx);
                    window.focus(&this.page.focus_handle(cx), cx);
                }
                _ => {}
            }
            cx.notify();
        });
        window.focus(&devtools.focus_handle(cx), cx);
        self.devtools = Some((devtools, token, events));
    }

    /// Closes the docked DevTools, if any.
    fn close_devtools(&mut self, cx: &App) {
        if let Some((devtools, token, _)) = self.devtools.take() {
            super::devtools::unregister(&token);
            devtools.read(cx).close();
        }
        self.devtools_bounds = None;
    }

    /// Shows the page's DevTools, inspecting the element at `inspect_at`
    /// (relative to the page) if given; without a point, hides them when
    /// they're open.
    pub fn toggle_devtools(
        &mut self,
        inspect_at: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The page's CSS pixels are logical pixels (gpui_web zooms them so).
        let point = inspect_at.map(|p| (f64::from(f32::from(p.x)), f64::from(f32::from(p.y))));
        if let Some((devtools, token, _)) = &self.devtools {
            match point {
                Some(point) if super::devtools::inspect(token, point) => {
                    window.focus(&devtools.focus_handle(cx), cx);
                    return;
                }
                // Its frontend lost the page: open DevTools afresh.
                Some(_) => self.close_devtools(cx),
                None => {
                    devtools.read(cx).close();
                    return;
                }
            }
        }
        if let Some(opening) = &mut self.devtools_opening {
            if point.is_some() {
                *opening = point;
            }
            return;
        }
        self.devtools_opening = Some(point);
        let hub = super::hub::hub(cx);
        let (host, ready) = hub.update(cx, |hub, cx| (hub.host(cx), hub.ready(&self.page, cx)));
        cx.spawn_in(window, async move |this, cx| {
            let registered = async {
                let host = host.await?;
                let target = ready.await?;
                super::devtools::register(host, target)
            }
            .await;
            let token = registered.as_ref().ok().map(|(token, _)| token.clone());
            let docked = this.update_in(cx, |this, window, cx| {
                let point = this.devtools_opening.take().flatten();
                match registered {
                    Ok((token, url)) => {
                        if let Some(point) = point {
                            super::devtools::inspect(&token, point);
                        }
                        let devtools =
                            hub.update(cx, |hub, cx| hub.open(&this.scope, &url, Owner::User, cx));
                        this.dock_devtools(devtools, token, window, cx);
                    }
                    Err(err) => {
                        window.push_notification(format!("DevTools couldn't open: {err}"), cx)
                    }
                }
                cx.notify();
            });
            // The tab closed meanwhile.
            if docked.is_err()
                && let Some(token) = token
            {
                super::devtools::unregister(&token);
            }
        })
        .detach();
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

    /// Shows the context menu `menu` asked for in `target`: the page, or its
    /// DevTools.
    fn show_menu(
        &mut self,
        menu: &ContextMenu,
        target: Entity<WebView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_page = target == self.page;
        let bounds = if in_page {
            self.page_bounds
        } else {
            self.devtools_bounds
        };
        let Some(bounds) = bounds else {
            return;
        };
        let position = bounds.origin + menu.position;
        let (can_go_back, can_go_forward, url) = {
            let page = target.read(cx);
            (page.can_go_back(), page.can_go_forward(), page.url())
        };
        let page = target.downgrade();
        let view = cx.entity().downgrade();
        let menu = menu.clone();
        let popup = PopupMenu::build(window, cx, move |popup, _, _| {
            let act = |label: &'static str, enabled: bool, f: fn(&WebView, &mut App)| {
                let page = page.clone();
                PopupMenuItem::new(label)
                    .disabled(!enabled)
                    .on_click(move |_, _, cx| {
                        page.update(cx, |page, cx| f(page, cx)).ok();
                    })
            };
            let open_tab = |label: SharedString, url: String| {
                let view = view.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.open_in_new_tab(url.clone(), window, cx))
                        .ok();
                })
            };
            let copy_text = |label: &'static str, text: String| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                })
            };
            // Only the page's own URLs leave Girard: DevTools links can point
            // at the loopback CDP bridge.
            let open_external = |label: &'static str, url: &str| {
                let url = super::external_url(url).filter(|_| in_page)?.to_string();
                Some(
                    PopupMenuItem::new(label)
                        .on_click(move |_, _, _| crate::launch::open_url(&url)),
                )
            };
            let mut popup = popup;
            if let Some(link) = menu.link_url.clone() {
                popup = popup
                    .item(open_tab("Open link in new tab".into(), link.clone()))
                    .when_some(
                        open_external("Open link in default browser", &link),
                        PopupMenu::item,
                    )
                    .item(copy_text("Copy link address", link))
                    .separator();
            }
            if let Some(image) = menu
                .media_url
                .clone()
                .filter(|_| menu.media_kind == MediaKind::Image)
            {
                popup = popup
                    .item(open_tab("Open image in new tab".into(), image.clone()))
                    .when_some(
                        open_external("Open image in default browser", &image),
                        PopupMenu::item,
                    )
                    .item(copy_text("Copy image address", image))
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
                let selection = menu.selection_text.trim();
                if !selection.is_empty() {
                    popup = popup.item(act("Copy", true, WebView::copy));
                    if in_page {
                        popup = popup.item(open_tab(
                            search_label(selection).into(),
                            super::search_url(selection),
                        ));
                    }
                    popup = popup.separator();
                }
                if in_page {
                    popup = popup
                        .item(act("Back", can_go_back, |page: &WebView, _: &mut App| {
                            page.go_back()
                        }))
                        .item(act(
                            "Forward",
                            can_go_forward,
                            |page: &WebView, _: &mut App| page.go_forward(),
                        ))
                        .item(act("Reload", true, |page: &WebView, _: &mut App| {
                            page.reload()
                        }))
                        .when_some(
                            open_external("Open page in default browser", &url),
                            PopupMenu::item,
                        )
                        .separator();
                }
                popup = popup.item(act("Select all", true, |page: &WebView, _: &mut App| {
                    page.select_all()
                }));
                if in_page && !url.is_empty() && !url.starts_with("view-source:") {
                    popup = popup.item(open_tab(
                        "View page source".into(),
                        format!("view-source:{url}"),
                    ));
                }
            }
            if in_page {
                let view = view.clone();
                let at = menu.position;
                popup = popup
                    .separator()
                    .item(
                        PopupMenuItem::new("Inspect").on_click(move |_, window, cx| {
                            view.update(cx, |view, cx| view.toggle_devtools(Some(at), window, cx))
                                .ok();
                        }),
                    );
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

    /// Tries again to start the browser engine and open the page, after
    /// it couldn't.
    fn retry(&mut self, cx: &mut Context<Self>) {
        let retried = super::hub::hub(cx).update(cx, |hub, cx| hub.retry(cx));
        self.retry_failed = !retried;
        cx.notify();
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
        let external = super::external_url(&page.url()).is_some();
        let devtools = self.devtools.is_some();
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
                    .disabled(!external)
                    .accessibility_label("Open in default browser")
                    .tooltip("Open in default browser")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(url) = super::external_url(&this.page.read(cx).url()) {
                            crate::launch::open_url(url);
                        }
                    })),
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
            .child(
                crate::design::compact_button("browser-devtools")
                    .icon(Lucide::SquareTerminal)
                    .ghost()
                    .selected(devtools)
                    .disabled(!open && !devtools)
                    .accessibility_label("Developer tools")
                    .tooltip("Developer tools")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_devtools(None, window, cx)),
                    ),
            )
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

    /// Where `page` shows, with the editing keys aimed at it; `laid_out`
    /// learns where it was laid out.
    fn page_area(
        &self,
        id: &'static str,
        page: &Entity<WebView>,
        cx: &mut Context<Self>,
        laid_out: fn(&mut Self, Bounds<Pixels>),
    ) -> Stateful<Div> {
        let entity = cx.entity();
        div()
            .id(id)
            .key_context(PAGE_CONTEXT)
            .relative()
            .min_h_0()
            .overflow_hidden()
            .on_action(to_page::<BrowserCopy>(page, |page, cx| page.copy(cx)))
            .on_action(to_page::<BrowserCut>(page, |page, cx| page.cut(cx)))
            .on_action(to_page::<BrowserPaste>(page, |page, cx| {
                page.paste_from_clipboard(cx)
            }))
            // The Edit menu's items, which macOS sends for Cmd+C/X/V.
            .on_action(to_page::<input::Copy>(page, |page, cx| page.copy(cx)))
            .on_action(to_page::<input::Cut>(page, |page, cx| page.cut(cx)))
            .on_action(to_page::<input::Paste>(page, |page, cx| {
                page.paste_from_clipboard(cx)
            }))
            .on_action(to_page::<input::Undo>(page, |page, _| page.undo()))
            .on_action(to_page::<input::Redo>(page, |page, _| page.redo()))
            .on_action(to_page::<input::SelectAll>(page, |page, _| {
                page.select_all()
            }))
            .child(
                canvas(
                    move |bounds, _, cx| entity.update(cx, |view, _| laid_out(view, bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(page.clone())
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
        let external = super::external_url(&self.page.read(cx).url()).is_some();
        let open_external = crate::design::button("browser-notice-open-external")
            .label("Open in default browser")
            .icon(Lucide::ExternalLink)
            .secondary()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(url) = super::external_url(&this.page.read(cx).url()) {
                    crate::launch::open_url(url);
                }
            }));
        Some(match error {
            Some(error) => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("The browser couldn't start"),
                )
                .child(div().text_xs().text_center().child(error))
                .child(
                    h_flex()
                        .gap_2()
                        .when(!self.retry_failed, |row| {
                            row.child(
                                crate::design::button("browser-notice-retry")
                                    .label("Try again")
                                    .icon(Lucide::RotateCw)
                                    .secondary()
                                    .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                            )
                        })
                        .when(external, |row| row.child(open_external)),
                )
                .when(self.retry_failed, |body| {
                    body.child(
                        div()
                            .text_xs()
                            .text_center()
                            .child("Restart Girard to try the built-in browser again."),
                    )
                })
                .into_any_element(),
            None => body
                .child(
                    div()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("This page crashed"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            crate::design::button("browser-crashed-reload")
                                .label("Reload")
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                        )
                        .when(external, |row| row.child(open_external)),
                )
                .into_any_element(),
        })
    }
}

/// An action handler that runs `f` on `page`.
fn to_page<A: Action>(
    page: &Entity<WebView>,
    f: fn(&mut WebView, &mut Context<WebView>),
) -> impl Fn(&A, &mut Window, &mut App) + 'static {
    let page = page.downgrade();
    move |_, _, cx| {
        page.update(cx, f).ok();
    }
}

/// The search item's label for `selection`, quoting its start.
fn search_label(selection: &str) -> String {
    let words = selection.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut quoted: String = words.chars().take(SEARCH_LABEL_CHARS).collect();
    if words.chars().count() > SEARCH_LABEL_CHARS {
        quoted = format!("{}…", quoted.trim_end());
    }
    format!("Search DuckDuckGo for \u{201c}{quoted}\u{201d}")
}

impl Render for BrowserView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        // The page itself draws nothing here: Chromium's output shows
        // through the window's background (gpui_web::HoleBackground).
        let page = match self.notice(cx) {
            Some(notice) => notice,
            None => self
                .page_area("browser-page", &self.page, cx, |view, bounds| {
                    view.page_bounds = Some(bounds)
                })
                .flex_1()
                .on_action(cx.listener(|this, _: &BrowserBack, _, cx| this.page.read(cx).go_back()))
                .on_action(
                    cx.listener(|this, _: &BrowserForward, _, cx| this.page.read(cx).go_forward()),
                )
                .into_any_element(),
        };
        let page = match self
            .devtools
            .as_ref()
            .map(|(devtools, _, _)| devtools.clone())
        {
            None => page,
            Some(devtools) => {
                let area = self.area_bounds.map(|b| b.size.height);
                let height = self
                    .devtools_height
                    .or(area.map(|h| h * DEVTOOLS_SHARE))
                    .unwrap_or(px(300.));
                let height = match area {
                    Some(area) => height.min(area - px(MIN_PANE)).max(px(MIN_PANE)),
                    None => height,
                };
                let entity = cx.entity();
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<DevToolsDrag>, _, cx| {
                            this.devtools_height =
                                Some(event.bounds.bottom() - event.event.position.y);
                            cx.notify();
                        },
                    ))
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                entity.update(cx, |view, _| view.area_bounds = Some(bounds))
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(page)
                    .child(
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .h(px(1.))
                            .bg(cx.theme().border),
                    )
                    .child(
                        self.page_area("browser-devtools-page", &devtools, cx, |view, bounds| {
                            view.devtools_bounds = Some(bounds)
                        })
                        .h(height)
                        .flex_shrink_0(),
                    )
                    // After both panes, so neither covers the band's reach.
                    .children(area.map(|area| {
                        let view = cx.entity().downgrade();
                        crate::workspace::resize_band::row_resize_band(
                            "browser-devtools-divider",
                            area - height - px(1.),
                            DevToolsDrag,
                            "Drag to resize DevTools, double-click to reset",
                            move |cx| {
                                view.update(cx, |view, cx| {
                                    view.devtools_height = None;
                                    cx.notify();
                                })
                                .ok();
                            },
                        )
                    }))
                    .into_any_element()
            }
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
            .on_action(cx.listener(|this, _: &BrowserToggleDevTools, window, cx| {
                this.toggle_devtools(None, window, cx)
            }))
            .child(self.toolbar(cx))
            .children(dialog)
            .child(page)
            .children(menu)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;

    /// Without `gpui_web::init` the engine never starts, as when Chromium
    /// fails to: the tab shows the notice, and Try again says to restart.
    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/browser-notice-ui-test"]
    fn browser_notice_ui_preview() {
        use crate::assets::Assets;
        use gpui_kit::component::{Theme, ThemeMode};
        use gpui_kit::{HeadlessAppContext, px, size};
        use std::sync::Arc;

        let output = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/browser-notice-ui-test");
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
                .open_window(size(px(720.), px(420.)), |window, cx| {
                    let view = cx.new(|cx| {
                        BrowserView::new(
                            "preview".into(),
                            None,
                            None,
                            Open::Url("https://example.com/".into()),
                            window,
                            cx,
                        )
                    });
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let frames = |cx: &mut HeadlessAppContext| {
                for _ in 0..3 {
                    cx.run_until_parked();
                    cx.advance_clock(std::time::Duration::from_millis(250));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
            };
            frames(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("failed-{appearance}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("browser-notice-retry", cx)
            })
            .unwrap();
            frames(&mut cx);
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("retry-failed-{appearance}.png")))
                .unwrap();
        }
    }
}
