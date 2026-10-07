//! The main window: sign-in, session sidebar, transcript and composer.

use std::{path::PathBuf, sync::Arc};

use claude_harness::PermissionMode;
use copilot_auth::DeviceCode;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    message_scroller::MessageScroller,
    scroll::ScrollableElement as _,
    searchable_list::SearchableListItem,
    select::{Select, SelectEvent, SelectState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{StyledExt as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::{
    chat,
    connection::{self, Connection},
    runtime::on_tokio,
    session::{Session, SessionEvent, SpawnContext, Status},
    store::{self, SessionRecord, Settings},
};

// MARK: Select items

#[derive(Clone)]
pub struct ModelItem {
    id: SharedString,
    title: SharedString,
}

impl SearchableListItem for ModelItem {
    type Value = SharedString;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &SharedString {
        &self.id
    }
}

#[derive(Clone)]
pub struct ModeItem {
    mode: PermissionMode,
    title: SharedString,
}

impl SearchableListItem for ModeItem {
    type Value = PermissionMode;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &PermissionMode {
        &self.mode
    }
}

fn mode_items() -> Vec<ModeItem> {
    PermissionMode::ALL
        .iter()
        .map(|m| ModeItem {
            mode: *m,
            title: m.label().into(),
        })
        .collect()
}

fn model_items(conn: &Connection) -> Vec<ModelItem> {
    conn.models
        .iter()
        .map(|m| {
            let title = match m.multiplier() {
                Some(x) if x != 1.0 => format!("{} · {x}x", m.display_name()),
                _ => m.display_name().to_string(),
            };
            ModelItem {
                id: m.id.clone().into(),
                title: title.into(),
            }
        })
        .collect()
}

// MARK: Auth state

enum Auth {
    Checking,
    SignedOut { error: Option<String> },
    Device { code: DeviceCode },
    SignedIn(Arc<Connection>),
}

pub struct Workspace {
    auth: Auth,
    claude_path: Option<PathBuf>,
    sessions: Vec<Entity<Session>>,
    active: Option<Entity<Session>>,
    settings: Settings,
    composer: Entity<TextareaState>,
    model_select: Entity<SelectState<Vec<ModelItem>>>,
    mode_select: Entity<SelectState<Vec<ModeItem>>>,
    connect_task: Option<Task<()>>,
    login_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder(
                    "Ask Claude to do something…  (Enter to send, Shift+Enter for a new line)",
                )
                .submit_on_enter(true)
        });
        let model_select = cx.new(|cx| SelectState::new(Vec::<ModelItem>::new(), None, window, cx));
        let mode_select =
            cx.new(|cx| SelectState::new(mode_items(), Some(IndexPath::new(1)), window, cx));

        let mut subs = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        this.send(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &model_select,
                window,
                |this, _, event: &SelectEvent<Vec<ModelItem>>, _, cx| {
                    let SelectEvent::Confirm(Some(id)) = event else {
                        return;
                    };
                    this.settings.last_model = Some(id.to_string());
                    this.save_settings();
                    if let Some(s) = &this.active {
                        s.update(cx, |s, cx| s.set_model(id.to_string(), cx));
                    }
                },
            ),
            cx.subscribe_in(
                &mode_select,
                window,
                |this, _, event: &SelectEvent<Vec<ModeItem>>, _, cx| {
                    let SelectEvent::Confirm(Some(mode)) = event else {
                        return;
                    };
                    this.settings.last_mode = Some(*mode);
                    this.save_settings();
                    if let Some(s) = &this.active {
                        s.update(cx, |s, cx| s.set_mode(*mode, cx));
                    }
                },
            ),
        ];

        let settings = store::load_settings();
        let sessions: Vec<Entity<Session>> = store::load_sessions()
            .into_iter()
            .map(|r| cx.new(|cx| Session::new(r, cx)))
            .collect();
        for s in &sessions {
            subs.extend(Self::watch_session(s, window, cx));
        }
        let active = settings
            .active_session
            .as_ref()
            .and_then(|id| sessions.iter().find(|s| s.read(cx).id() == id))
            .or(sessions.first())
            .cloned();

        let claude_path = claude_harness::find_claude_binary();
        if claude_path.is_none() {
            tracing::warn!("claude binary not found");
        }

        let mut this = Self {
            auth: Auth::Checking,
            claude_path,
            sessions,
            active,
            settings,
            composer,
            model_select,
            mode_select,
            connect_task: None,
            login_task: None,
            _subscriptions: subs,
        };
        this.connect(None, window, cx);
        this.sync_selects(window, cx);
        this
    }

    fn watch_session(
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        [
            cx.observe(session, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                session,
                window,
                |this, session, event: &SessionEvent, window, cx| match event {
                    SessionEvent::ModeChanged => {
                        if this.active.as_ref() == Some(session) {
                            this.sync_selects(window, cx);
                        }
                    }
                },
            ),
        ]
    }

    fn connection(&self) -> Option<&Arc<Connection>> {
        match &self.auth {
            Auth::SignedIn(c) => Some(c),
            _ => None,
        }
    }

    fn save_settings(&self) {
        if let Err(err) = store::save_settings(&self.settings) {
            tracing::warn!("{err:#}");
        }
    }

    // MARK: Auth

    /// Connects with `token`, or with the stored token when `None`.
    fn connect(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.auth = Auth::Checking;
        cx.notify();
        self.connect_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = on_tokio(async move {
                if let Some(dev) = connection::dev_connection() {
                    return Ok(Some(dev));
                }
                let token = match token {
                    Some(t) => t,
                    None => match copilot_auth::store::load_oauth_token()? {
                        Some(t) => t,
                        None => return Ok(None),
                    },
                };
                connection::connect(token).await.map(Some)
            })
            .await;
            this.update_in(cx, |this, window, cx| {
                this.auth = match result {
                    Ok(Some(conn)) => Auth::SignedIn(Arc::new(conn)),
                    Ok(None) => Auth::SignedOut { error: None },
                    Err(err) => {
                        tracing::warn!("connect failed: {err:#}");
                        Auth::SignedOut {
                            error: Some(format!("{err:#}")),
                        }
                    }
                };
                this.refresh_models(window, cx);
                this.send_dev_prompt(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Dev-only: with `ZEDPILOT_DEV_UPSTREAM` set, auto-sends `ZEDPILOT_DEV_PROMPT`
    /// to the active session once, for scripted UI checks.
    fn send_dev_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("ZEDPILOT_DEV_UPSTREAM").is_none() || self.connection().is_none() {
            return;
        }
        let Some(prompt) = std::env::var("ZEDPILOT_DEV_PROMPT")
            .ok()
            .filter(|p| !p.is_empty())
        else {
            return;
        };
        static SENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if SENT.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.composer
            .update(cx, |c, cx| c.set_value(prompt, window, cx));
        self.send(window, cx);
    }

    fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auth = Auth::Checking;
        cx.notify();
        self.login_task = Some(cx.spawn_in(window, async move |this, cx| {
            let code = on_tokio(async {
                copilot_auth::start_device_flow(&copilot_auth::http_client()).await
            })
            .await;
            let code = match code {
                Ok(code) => code,
                Err(err) => {
                    this.update(cx, |this, cx| {
                        this.auth = Auth::SignedOut {
                            error: Some(format!("{err:#}")),
                        };
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.user_code.clone()));
                if let Err(err) = open::that(&code.verification_uri) {
                    tracing::warn!("open browser: {err}");
                }
                this.auth = Auth::Device { code: code.clone() };
                cx.notify();
            })
            .ok();
            let token = on_tokio(async move {
                let token =
                    copilot_auth::poll_device_flow(&copilot_auth::http_client(), &code).await?;
                if let Err(err) = copilot_auth::store::save_oauth_token(&token) {
                    tracing::warn!("could not save token to keychain: {err:#}");
                }
                Ok(token)
            })
            .await;
            this.update_in(cx, |this, window, cx| match token {
                Ok(token) => this.connect(Some(token), window, cx),
                Err(err) => {
                    this.auth = Auth::SignedOut {
                        error: Some(format!("{err:#}")),
                    };
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        self.login_task = None;
        self.auth = Auth::SignedOut { error: None };
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        for s in &self.sessions {
            s.update(cx, |s, cx| s.stop(cx));
        }
        if let Err(err) = copilot_auth::store::clear_oauth_token() {
            tracing::warn!("{err:#}");
        }
        self.auth = Auth::SignedOut { error: None };
        cx.notify();
    }

    // MARK: Sessions

    fn refresh_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self
            .connection()
            .map(|c| model_items(c))
            .unwrap_or_default();
        self.model_select
            .update(cx, |s, cx| s.set_items(items, window, cx));
        self.sync_selects(window, cx);
    }

    /// Point the model / mode pickers at the active session's settings.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (model, mode) = match &self.active {
            Some(s) => {
                let r = &s.read(cx).record;
                (r.model.clone(), r.mode)
            }
            None => (self.default_model(), self.default_mode()),
        };
        let model = model.or_else(|| self.default_model());
        if let Some(model) = model {
            let value = SharedString::from(model);
            self.model_select
                .update(cx, |s, cx| s.set_selected_value(&value, window, cx));
        }
        self.mode_select
            .update(cx, |s, cx| s.set_selected_value(&mode, window, cx));
    }

    fn default_model(&self) -> Option<String> {
        let conn = self.connection()?;
        self.settings
            .last_model
            .clone()
            .filter(|m| conn.has_model(m))
            .or_else(|| conn.default_model().map(|m| m.id.clone()))
    }

    fn default_mode(&self) -> PermissionMode {
        self.settings.last_mode.unwrap_or_default()
    }

    fn activate(&mut self, session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.active_session = Some(session.read(cx).id().to_string());
        self.save_settings();
        self.active = Some(session);
        self.sync_selects(window, cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Start session".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.create_session(dir, window, cx))
                .ok();
        })
        .detach();
    }

    fn create_session(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let record = SessionRecord::new(dir, self.default_model(), self.default_mode());
        let session = cx.new(|cx| Session::new(record, cx));
        session.read(cx).save();
        let subs = Self::watch_session(&session, window, cx);
        self._subscriptions.extend(subs);
        self.sessions.insert(0, session.clone());
        self.activate(session, window, cx);
    }

    fn delete_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        session.update(cx, |s, cx| s.stop(cx));
        let id = session.read(cx).id().to_string();
        if let Err(err) = store::delete_session(&id) {
            tracing::warn!("{err:#}");
        }
        self.sessions.retain(|s| s != &session);
        if self.active.as_ref() == Some(&session) {
            self.active = None;
            if let Some(next) = self.sessions.first().cloned() {
                self.activate(next, window, cx);
            }
        }
        cx.notify();
    }

    fn spawn_context(&self) -> Result<SpawnContext, String> {
        let conn = self
            .connection()
            .ok_or("Not signed in to GitHub Copilot.")?;
        let claude_path = self.claude_path.clone().ok_or(
            "Claude Code CLI not found. Install it with `mise install` (or set ZEDPILOT_CLAUDE_PATH).",
        )?;
        Ok(SpawnContext {
            claude_path,
            proxy: conn.proxy.clone(),
            settings_env: conn.model_env(),
        })
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let ctx = match self.spawn_context() {
            Ok(ctx) => ctx,
            Err(err) => {
                window.push_notification(err, cx);
                return;
            }
        };
        self.composer
            .update(cx, |c, cx| c.set_value("", window, cx));
        session.update(cx, |s, cx| s.send(text, &ctx, cx));
    }

    // MARK: Render

    fn render_auth(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body: AnyElement = match &self.auth {
            Auth::Checking => h_flex()
                .gap_2()
                .text_color(theme.muted_foreground)
                .child(Spinner::new().small())
                .child("Connecting to GitHub Copilot…")
                .into_any_element(),
            Auth::SignedOut { error } => v_flex()
                .gap_3()
                .items_center()
                .child(
                    Button::new("sign-in")
                        .primary()
                        .icon(IconName::Github)
                        .label("Sign in with GitHub")
                        .on_click(cx.listener(|this, _, window, cx| this.sign_in(window, cx))),
                )
                .when_some(error.clone(), |d, e| {
                    d.child(
                        div()
                            .max_w(px(460.))
                            .text_xs()
                            .text_color(theme.danger)
                            .child(e),
                    )
                })
                .into_any_element(),
            Auth::Device { code } => {
                let user_code = code.user_code.clone();
                let uri = code.verification_uri.clone();
                v_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!("Enter this code at {uri}")),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .rounded(theme.radius_lg)
                            .bg(theme.muted)
                            .text_3xl()
                            .font_family(theme.mono_font_family.clone())
                            .font_semibold()
                            .child(user_code.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("copy")
                                    .icon(IconName::Copy)
                                    .label("Copy code")
                                    .small()
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            user_code.clone(),
                                        ))
                                    }),
                            )
                            .child(
                                Button::new("open")
                                    .icon(IconName::ExternalLink)
                                    .label("Open GitHub")
                                    .small()
                                    .on_click(move |_, _, _| {
                                        let _ = open::that(&uri);
                                    }),
                            )
                            .child(
                                Button::new("cancel")
                                    .label("Cancel")
                                    .small()
                                    .ghost()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_sign_in(cx)),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Spinner::new().xsmall())
                            .child("Waiting for authorization…"),
                    )
                    .into_any_element()
            }
            Auth::SignedIn(_) => div().into_any_element(),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_6()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::Bot).large().text_color(theme.primary))
                    .child(div().text_2xl().font_semibold().child("Zedpilot"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Run Claude Code agents with your GitHub Copilot subscription"),
                    ),
            )
            .child(body)
    }

    fn render_sidebar(
        &mut self,
        conn: &Arc<Connection>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut list = v_flex().gap_0p5().p_2();
        for (i, session) in self.sessions.iter().enumerate() {
            let s = session.read(cx);
            let active = self.active.as_ref() == Some(session);
            let status = s.status();
            let dot = match status {
                Status::Idle => theme.muted_foreground.opacity(0.4),
                Status::Working => theme.info,
                Status::NeedsInput => theme.warning,
                Status::Error => theme.danger,
            };
            let indicator: AnyElement = if status == Status::Working {
                Spinner::new().xsmall().color(theme.info).into_any_element()
            } else {
                div().size(px(8.)).rounded_full().bg(dot).into_any_element()
            };
            let folder = store::folder_name(&s.record.cwd);
            let title = s.record.title.clone();
            let group = SharedString::from(format!("row-{i}"));
            list = list.child(
                h_flex()
                    .id(("session", i))
                    .group(group.clone())
                    .w_full()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme.sidebar_accent)
                            .text_color(theme.sidebar_accent_foreground)
                    })
                    .when(!active, |d| {
                        d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                    })
                    .child(div().w(px(14.)).flex().justify_center().child(indicator))
                    .child(
                        v_flex()
                            .flex_1()
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_sm()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .child(folder),
                            ),
                    )
                    .child(
                        div().invisible().group_hover(group, |d| d.visible()).child(
                            Button::new(("delete", i))
                                .icon(
                                    Icon::new(gpui_kit::assets::IconName::Trash)
                                        .text_color(theme.danger),
                                )
                                .xsmall()
                                .ghost()
                                .tooltip("Delete session")
                                .on_click(cx.listener({
                                    let session = session.clone();
                                    move |this, _, window, cx| {
                                        this.delete_session(session.clone(), window, cx)
                                    }
                                })),
                        ),
                    )
                    .on_click(cx.listener({
                        let session = session.clone();
                        move |this, _, window, cx| this.activate(session.clone(), window, cx)
                    })),
            );
        }

        v_flex()
            .w(px(272.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::Bot).small().text_color(theme.primary))
                            .child(div().font_semibold().child("Zedpilot")),
                    )
                    .child(
                        Button::new("new-session")
                            .icon(IconName::Plus)
                            .small()
                            .ghost()
                            .tooltip("New session (choose a folder)")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_session(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(list),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(Icon::new(IconName::Github).small())
                    .child(
                        v_flex()
                            .flex_1()
                            .overflow_hidden()
                            .child(div().text_sm().child(conn.user.login.clone()))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("Copilot {}", conn.sku.clone().unwrap_or_default()),
                            )),
                    )
                    .child(
                        Button::new("sign-out")
                            .label("Sign out")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                    ),
            )
    }

    fn render_main(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(session) = self.active.clone() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::FolderOpen).large())
                .child("Open a folder to start an agent session")
                .child(
                    Button::new("empty-new")
                        .primary()
                        .icon(IconName::Plus)
                        .label("New session")
                        .on_click(cx.listener(|this, _, window, cx| this.new_session(window, cx))),
                )
                .into_any_element();
        };

        let s = session.read(cx);
        let busy = s.is_busy();
        let status = s.status();
        let title = s.record.title.clone();
        let cwd = s.record.cwd.clone();
        let empty = s.record.items.is_empty();
        let count = s.record.items.len();
        let scroller_state = s.scroller.clone();
        let sid = s.record.id.clone();
        let status_text = match status {
            Status::Idle => "Idle",
            Status::Working => "Working",
            Status::NeedsInput => "Needs input",
            Status::Error => "Error",
        };

        let header = h_flex()
            .px_4()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .font_semibold()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .overflow_hidden()
                            .child(cwd.display().to_string()),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status_text),
            )
            .child(
                Button::new("reveal")
                    .icon(IconName::FolderOpen)
                    .small()
                    .ghost()
                    .tooltip("Open folder")
                    .on_click(move |_, _, _| {
                        let _ = open::that(&cwd);
                    }),
            );

        let transcript: AnyElement = if empty {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Describe a task and Claude Code will work on it in this folder.")
                .into_any_element()
        } else {
            let renderer_session = session.clone();
            div()
                .flex_1()
                .min_h_0()
                .child(
                    MessageScroller::new(
                        SharedString::from(format!("scroller-{sid}")),
                        scroller_state,
                        move |ix, _, cx| {
                            div().w_full().flex().justify_center().px_4().py_1().child(
                                div().w_full().max_w(px(860.)).child(chat::render_item(
                                    &renderer_session,
                                    ix,
                                    cx,
                                )),
                            )
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        };
        let _ = count;

        let composer = div()
            .w_full()
            .flex()
            .justify_center()
            .px_4()
            .pb_3()
            .pt_2()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(860.))
                    .gap_2()
                    .p_2()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(Textarea::new(&self.composer).appearance(false))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Select::new(&self.model_select)
                                    .small()
                                    .w(px(240.))
                                    .placeholder("Model"),
                            )
                            .child(Select::new(&self.mode_select).small().w(px(140.)))
                            .child(div().flex_1())
                            .child(if busy {
                                Button::new("stop")
                                    .icon(IconName::Square)
                                    .label("Stop")
                                    .small()
                                    .danger()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(s) = &this.active {
                                            s.update(cx, |s, _| s.interrupt());
                                        }
                                    }))
                            } else {
                                Button::new("send")
                                    .icon(IconName::ArrowUp)
                                    .label("Send")
                                    .small()
                                    .primary()
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    )
                            }),
                    ),
            );

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(transcript)
            .child(composer)
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground);
        let Some(conn) = self.connection().cloned() else {
            return root.child(self.render_auth(cx));
        };
        let banner = self.claude_path.is_none().then(|| {
            div()
                .px_4()
                .py_1()
                .bg(theme.danger.opacity(0.12))
                .text_xs()
                .child("Claude Code CLI not found. Run `mise install` in the Zedpilot repo or set ZEDPILOT_CLAUDE_PATH.")
        });
        root.child(
            v_flex().size_full().children(banner).child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(&conn, cx))
                    .child(self.render_main(cx)),
            ),
        )
    }
}
