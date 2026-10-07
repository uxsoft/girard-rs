//! The main window: sign-in, session sidebar, transcript and composer.

use std::{path::PathBuf, sync::Arc};

use claude_harness::{PermissionMode, SlashCommand};
use copilot_auth::{DeviceCode, Model};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, IndexPath, Sizable as _, Theme,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{
        Enter, Escape, IndentInline, InlineToken, InputEvent, InputToken, MoveDown, MoveUp,
        Textarea, TextareaState,
    },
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
    commands::{self, Query},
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

/// What the slash-command popup above the composer offers.
enum Completion {
    Commands(Vec<SlashCommand>),
    /// Arguments of `/model`, standing in for Claude Code's model picker.
    Models(Vec<Model>),
}

impl Completion {
    fn len(&self) -> usize {
        match self {
            Self::Commands(c) => c.len(),
            Self::Models(m) => m.len(),
        }
    }
}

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
    /// Highlighted row of the slash-command popup.
    completion_ix: usize,
    /// Escape hides the popup until the composer text changes.
    completion_dismissed: bool,
    completion_scroll: ScrollHandle,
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
            cx.new(|cx| SelectState::new(mode_items(), Some(IndexPath::new(0)), window, cx));

        let mut subs = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    InputEvent::Change => this.composer_changed(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &model_select,
                window,
                |this, _, event: &SelectEvent<Vec<ModelItem>>, _, cx| {
                    let SelectEvent::Confirm(Some(id)) = event else {
                        return;
                    };
                    this.apply_model(id.to_string(), cx);
                },
            ),
            cx.subscribe_in(
                &mode_select,
                window,
                |this, _, event: &SelectEvent<Vec<ModeItem>>, _, cx| {
                    let SelectEvent::Confirm(Some(mode)) = event else {
                        return;
                    };
                    this.apply_mode(*mode, cx);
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
            completion_ix: 0,
            completion_dismissed: false,
            completion_scroll: ScrollHandle::new(),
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
                    SessionEvent::CommandsChanged => {
                        let commands = session.read(cx).commands.clone();
                        if !commands.is_empty() && commands != this.settings.last_commands {
                            this.settings.last_commands = commands;
                            this.save_settings();
                        }
                        cx.notify();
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

    /// Use `id` for the active session and as the default for new ones.
    fn apply_model(&mut self, id: String, cx: &mut Context<Self>) {
        self.settings.last_model = Some(id.clone());
        self.save_settings();
        if let Some(s) = &self.active {
            s.update(cx, |s, cx| s.set_model(id, cx));
        }
    }

    /// Use `mode` for the active session and as the default for new ones.
    fn apply_mode(&mut self, mode: PermissionMode, cx: &mut Context<Self>) {
        self.settings.last_mode = Some(mode);
        self.save_settings();
        if let Some(s) = &self.active {
            s.update(cx, |s, cx| s.set_mode(mode, cx));
        }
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
        if let Some((name, args)) = commands::parse(&text)
            && commands::is_local(name)
        {
            let (name, args) = (name.to_string(), args.to_string());
            self.run_local_command(&name, args, &session, window, cx);
            return;
        }
        self.send_text(text, &session, window, cx);
    }

    /// Sends `text` as a prompt; Claude Code itself runs any slash command in it.
    fn send_text(
        &mut self,
        text: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    /// The commands Zedpilot handles so its pickers stay in sync with them.
    fn run_local_command(
        &mut self,
        name: &str,
        args: String,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match name {
            "plan" => {
                self.apply_mode(PermissionMode::Plan, cx);
                session.update(cx, |s, cx| s.info("Enabled plan mode".into(), cx));
                if args.is_empty() {
                    self.composer
                        .update(cx, |c, cx| c.set_value("", window, cx));
                } else {
                    self.send_text(args, session, window, cx);
                }
            }
            "model" => {
                let Some(conn) = self.connection().cloned() else {
                    return;
                };
                let choices = || {
                    conn.models
                        .iter()
                        .map(|m| m.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                if args.is_empty() {
                    window.push_notification(
                        format!("Usage: /model <name>. Available: {}", choices()),
                        cx,
                    );
                    return;
                }
                let Some(model) = commands::resolve_model(&conn.models, &args) else {
                    window.push_notification(
                        format!("No Copilot model matches \"{args}\". Available: {}", choices()),
                        cx,
                    );
                    return;
                };
                let label = format!("Set model to {}", model.display_name());
                self.apply_model(model.id.clone(), cx);
                self.sync_selects(window, cx);
                session.update(cx, |s, cx| s.info(label, cx));
                self.composer
                    .update(cx, |c, cx| c.set_value("", window, cx));
            }
            _ => {}
        }
    }

    // MARK: Slash commands

    /// Zedpilot's commands plus the active session's Claude Code commands
    /// (or the last list any session reported, until it has its own).
    fn available_commands(&self, cx: &App) -> Vec<SlashCommand> {
        let claude = self
            .active
            .as_ref()
            .map(|s| &s.read(cx).commands)
            .filter(|c| !c.is_empty())
            .unwrap_or(&self.settings.last_commands);
        commands::merged(claude)
    }

    fn completion(&self, cx: &App) -> Option<Completion> {
        if self.completion_dismissed || self.active.is_none() {
            return None;
        }
        let text = self.composer.read(cx).value();
        let completion = match commands::query(&text)? {
            Query::Command(query) => {
                let all = self.available_commands(cx);
                Completion::Commands(
                    commands::matching(&all, query)
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            }
            Query::Argument {
                command: "model",
                arg,
            } => Completion::Models(
                commands::matching_models(&self.connection()?.models, arg)
                    .into_iter()
                    .cloned()
                    .collect(),
            ),
            Query::Argument { .. } => return None,
        };
        (completion.len() > 0).then_some(completion)
    }

    fn composer_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_ix = 0;
        self.completion_dismissed = false;
        self.completion_scroll.scroll_to_item(0);
        let (text, has_tokens) = {
            let c = self.composer.read(cx);
            (c.value(), !c.tokens().is_empty())
        };
        if text.starts_with('/') {
            // Starting Claude Code makes no model request and reports the
            // folder's own commands (project commands, skills).
            if let Some(session) = self.active.clone()
                && !session.read(cx).has_process()
                && let Ok(ctx) = self.spawn_context()
            {
                session.update(cx, |s, cx| {
                    if let Err(err) = s.ensure_started(&ctx, cx) {
                        tracing::warn!("prestarting claude: {err:#}");
                    }
                });
            }
            // Highlight a command typed out by hand once it's complete.
            if !has_tokens
                && let Some(Query::Argument { command, .. }) = commands::query(&text)
                && self.available_commands(cx).iter().any(|c| c.name == command)
            {
                let command = command.to_string();
                self.composer.update(cx, |c, cx| {
                    let cursor = c.cursor_position();
                    let token = InlineToken::new(command.clone(), format!("/{command}"));
                    if c
                        .replace_range_with_token(0..command.len() + 1, token, window, cx)
                        .is_ok()
                    {
                        c.set_cursor_position(cursor, window, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(len) = self.completion(cx).map(|c| c.len()) else {
            return false;
        };
        self.completion_ix = (self.completion_ix as isize + delta).rem_euclid(len as isize) as usize;
        self.completion_scroll.scroll_to_item(self.completion_ix);
        cx.notify();
        true
    }

    /// Takes the highlighted suggestion. With `run`, the command is executed
    /// right away (Enter); otherwise it is completed for arguments (Tab).
    fn accept_completion(&mut self, run: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(completion) = self.completion(cx) else {
            return false;
        };
        let ix = self.completion_ix.min(completion.len() - 1);
        match completion {
            Completion::Commands(commands) => {
                let name = commands[ix].name.clone();
                // A bare `/model` opens the model list, like Claude Code's picker.
                if run && name != "model" {
                    self.composer
                        .update(cx, |c, cx| c.set_value(format!("/{name}"), window, cx));
                    self.send(window, cx);
                } else {
                    self.set_command(&name, "", window, cx);
                }
            }
            Completion::Models(models) => {
                let id = models[ix].id.clone();
                self.set_command("model", &id, window, cx);
                if run {
                    self.send(window, cx);
                }
            }
        }
        true
    }

    /// Replaces the composer text with `/name ` (highlighted) and `args`.
    fn set_command(&mut self, name: &str, args: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| {
            c.set_value("", window, cx);
            let token = InlineToken::new(name.to_string(), format!("/{name}"));
            if c.replace_with_token(token, window, cx).is_err() {
                c.insert(format!("/{name}"), window, cx);
            }
            c.insert(format!(" {args}"), window, cx);
            c.focus(window, cx);
        });
        self.completion_ix = 0;
        cx.notify();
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

        let completion = self
            .completion(cx)
            .map(|c| self.render_completion(c, &theme, cx));
        let composer = div()
            .w_full()
            .flex()
            .justify_center()
            .px_4()
            .pb_3()
            .pt_2()
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .max_w(px(860.))
                    .gap_2()
                    .p_2()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    // While the slash-command popup is open it owns these keys.
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        if this.move_completion(-1, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        if this.move_completion(1, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                        if this.accept_completion(false, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                        if !action.shift && this.accept_completion(true, window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                        if this.completion(cx).is_some() {
                            this.completion_dismissed = true;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .when_some(completion, |d, popup| d.child(popup))
                    .child(
                        Textarea::new(&self.composer)
                            .appearance(false)
                            .token(|token, _, cx| {
                                let primary = cx.theme().primary;
                                InputToken::new(token)
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .when(!token.is_selected(), |t| {
                                        t.text_color(primary)
                                            .bg(primary.opacity(0.12))
                                            .border_color(primary.opacity(0.35))
                                    })
                            }),
                    )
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

    fn render_completion(
        &self,
        completion: Completion,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.completion_ix.min(completion.len() - 1);
        let mono = theme.mono_font_family.clone();
        let muted = |text: String| {
            div()
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(text)
        };
        let rows: Vec<(String, String, String)> = match &completion {
            Completion::Commands(commands) => commands
                .iter()
                .map(|c| {
                    (
                        format!("/{}", c.name),
                        c.argument_hint.clone(),
                        c.description.lines().next().unwrap_or("").to_string(),
                    )
                })
                .collect(),
            Completion::Models(models) => models
                .iter()
                .map(|m| (m.display_name().to_string(), String::new(), m.id.clone()))
                .collect(),
        };
        let is_commands = matches!(completion, Completion::Commands(_));
        div()
            .id("slash-completion")
            .absolute()
            .bottom_full()
            .left_0()
            .right_0()
            .mb_1()
            .max_h(px(8. * 28. + 10.))
            .overflow_y_scroll()
            .track_scroll(&self.completion_scroll)
            .p_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_sm()
            .children(rows.into_iter().enumerate().map(|(i, (title, hint, detail))| {
                h_flex()
                    .id(("completion", i))
                    .w_full()
                    .h(px(28.))
                    .gap_3()
                    .px_2()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(i == selected, |d| {
                        d.bg(theme.accent).text_color(theme.accent_foreground)
                    })
                    .when(i != selected, |d| d.hover(|d| d.bg(theme.accent.opacity(0.5))))
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .child(
                                div()
                                    .when(is_commands, |d| {
                                        d.font_family(mono.clone()).text_color(theme.primary)
                                    })
                                    .child(title),
                            )
                            .when(!hint.is_empty(), |d| d.child(muted(hint))),
                    )
                    .child(div().flex_1().min_w_0().child(muted(detail)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.completion_ix = i;
                        this.accept_completion(false, window, cx);
                    }))
            }))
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
