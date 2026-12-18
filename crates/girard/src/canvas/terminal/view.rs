//! The terminal tab: draws the emulator's grid and turns keys, mouse and
//! clipboard actions into input for the shell.

use crate::design::px;
use std::borrow::Cow;
use std::path::Path;

use alacritty_terminal::Term;
use alacritty_terminal::event::Event;
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::term::{TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::CursorShape;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, input, v_flex};
use gpui_kit::*;

use super::colors::{self, Palette};
use super::font;
use super::links::{self, Link};
use super::mouse::{self, MouseAction};
use super::{
    CONTEXT, Effect, EventProxy, InFront, TerminalCopy, TerminalCore, TerminalPaste, TerminalSize,
    keys,
};

/// Line height as a multiple of the font size.
const LINE_HEIGHT: f32 = 1.3;

pub enum TerminalEvent {
    TitleChanged,
    /// The shell ended; the tab closes.
    Exited,
}

/// Where the grid was last drawn, in window coordinates.
#[derive(Clone, Copy, Debug)]
struct Layout {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    cols: usize,
    rows: usize,
}

pub struct TerminalView {
    core: Result<TerminalCore, String>,
    /// What the tab shows while its container starts.
    starting: Option<SharedString>,
    /// The command to run once the container's shell starts.
    pending_command: Option<String>,
    /// Ends the shell inside its container with the tab.
    _guard: Option<agent_core::container::ExecGuard>,
    focus_handle: FocusHandle,
    palette: Palette,
    layout: Option<Layout>,
    /// A left-button drag is extending the selection.
    selecting: bool,
    /// The cell the last motion report was for.
    reported_cell: Option<(usize, usize)>,
    /// Wheel movement short of a whole line.
    scroll_remainder: f32,
    link_regex: RegexSearch,
    /// The link under the pointer while the link modifier is held.
    hovered_link: Option<Link>,
    mouse_position: Option<Point<Pixels>>,
    _events: Task<()>,
    /// Redraws when the font setting changes.
    _font: Subscription,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalView {
    /// Starts the user's shell in `cwd`, with `env` set on it.
    pub fn with_env(cwd: &Path, env: Vec<(String, String)>, cx: &mut Context<Self>) -> Self {
        let (core, events) =
            match TerminalCore::spawn_with_env(cwd, None, TerminalSize::default(), env) {
                Ok((core, rx)) => (Ok(core), Self::pump(rx, cx)),
                Err(err) => {
                    tracing::warn!("terminal in {}: {err:#}", cwd.display());
                    (Err(format!("{err:#}")), Task::ready(()))
                }
            };
        Self::with_core(core, events, cx)
    }

    fn with_core(
        core: Result<TerminalCore, String>,
        events: Task<()>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            core,
            starting: None,
            pending_command: None,
            _guard: None,
            focus_handle: cx.focus_handle(),
            palette: theme_palette(cx),
            layout: None,
            selecting: false,
            reported_cell: None,
            scroll_remainder: 0.,
            link_regex: links::url_regex(),
            hovered_link: None,
            mouse_position: None,
            _events: events,
            _font: cx.observe_global::<font::TerminalFont>(|_, cx| cx.notify()),
        }
    }

    /// Starts a login shell in `cwd` inside the container `prepare` starts,
    /// for a session whose agent has a sandbox; `sandbox` names it meanwhile.
    /// The shell gets `env` on top of the container's environment.
    pub fn in_container(
        cwd: &Path,
        sandbox: &str,
        env: Vec<(String, String)>,
        prepare: Task<Result<agent_core::container::ContainerExec, String>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::with_core(Err(String::new()), Task::ready(()), cx);
        this.starting = Some(format!("Starting the “{sandbox}” sandbox…").into());
        let cwd = cwd.to_path_buf();
        this._events = cx.spawn(async move |this, cx| {
            let exec = prepare.await;
            this.update(cx, |this, cx| {
                this.starting = None;
                match exec {
                    Ok(exec) => this.start_in(&cwd, &env, &exec, cx),
                    Err(err) => this.core = Err(err),
                }
                cx.notify();
            })
            .ok();
        });
        this
    }

    /// Runs the shell in `exec`'s container.
    fn start_in(
        &mut self,
        cwd: &Path,
        env: &[(String, String)],
        exec: &agent_core::container::ContainerExec,
        cx: &mut Context<Self>,
    ) {
        let mut shell = tokio::process::Command::new("sh");
        shell
            .args(["-c", r#"exec "$(command -v bash || command -v sh)" -l"#])
            .current_dir(cwd);
        // The terminal sets these on the podman client.
        for name in ["TERM", "COLORTERM", "TERM_PROGRAM"] {
            shell.env(name, "");
        }
        shell.envs(env.iter().map(|(k, v)| (k, v)));
        let (wrapped, guard) = exec.wrap(shell, true);
        let std = wrapped.as_std();
        let program = std.get_program().to_string_lossy().into_owned();
        let args = std
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // The values of the variables `wrap` names to podman.
        let client_env = std
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        match TerminalCore::spawn_with_env(
            cwd,
            Some(super::Shell::new(program, args)),
            TerminalSize::default(),
            client_env,
        ) {
            Ok((core, rx)) => {
                self.core = Ok(core);
                self._events = Self::pump(rx, cx);
                self._guard = Some(guard);
                if let Some(command) = self.pending_command.take() {
                    self.run_command(&command);
                }
            }
            Err(err) => {
                tracing::warn!("container terminal in {}: {err:#}", cwd.display());
                self.core = Err(format!("{err:#}"));
            }
        }
    }

    /// The title the shell set, if any.
    pub fn title(&self) -> Option<&str> {
        self.core.as_ref().ok()?.title()
    }

    /// Whether closing the tab would stop a program; see
    /// [`TerminalCore::runs_program`].
    pub fn runs_program(&self) -> bool {
        self.core.as_ref().is_ok_and(TerminalCore::runs_program)
    }

    /// Types `command` at the prompt and runs it, once the shell has
    /// started when its container is still starting; the shell keeps the
    /// tab open after the command ends.
    pub fn run_command(&mut self, command: &str) {
        match &self.core {
            Ok(core) => core.input(format!("{command}\r").into_bytes()),
            Err(_) if self.starting.is_some() => self.pending_command = Some(command.into()),
            Err(_) => {}
        }
    }

    /// Asks the command in the foreground to end, as Ctrl+C does, or as
    /// Ctrl+\\ does when `hard`.
    pub fn interrupt(&self, hard: bool) {
        if let Ok(core) = &self.core {
            core.write(if hard { &b"\x1c"[..] } else { &b"\x03"[..] });
        }
    }

    /// What input goes to; unknown in a container.
    pub fn in_front(&self) -> InFront {
        match &self.core {
            Ok(core) if !self.containerized() => core.in_front(),
            _ => InFront::Unknown,
        }
    }

    /// Whether the shell runs in a container, whose processes aren't this
    /// computer's to end.
    pub fn containerized(&self) -> bool {
        self._guard.is_some() || self.starting.is_some()
    }

    /// Sends `text` to the shell as if typed.
    #[cfg(test)]
    pub fn type_text(&self, text: &str) {
        if let Ok(core) = &self.core {
            core.input(text.as_bytes().to_vec());
        }
    }

    /// The visible screen as text, one line per row.
    #[cfg(test)]
    pub fn screen_text(&self) -> String {
        use alacritty_terminal::grid::Dimensions as _;
        let Ok(core) = &self.core else {
            return String::new();
        };
        let term = core.lock();
        let last = GridPoint::new(
            Line(term.screen_lines() as i32 - 1),
            Column(term.columns() - 1),
        );
        term.bounds_to_string(GridPoint::new(Line(0), Column(0)), last)
    }

    /// The grid as last drawn, in columns and rows.
    #[cfg(test)]
    pub fn grid_size(&self) -> Option<(usize, usize)> {
        self.layout.map(|layout| (layout.cols, layout.rows))
    }

    /// Handles the emulator's events in batches, redrawing once per batch.
    fn pump(mut rx: UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let mut batch = vec![event];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                if this
                    .update(cx, |this, cx| this.handle_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn handle_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let Ok(core) = &mut self.core else {
            return;
        };
        let (mut title, mut exited) = (false, false);
        for event in events {
            match core.handle_event(event, &self.palette) {
                Effect::Clipboard(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Effect::TitleChanged => title = true,
                Effect::Exited => exited = true,
                Effect::None => {}
            }
        }
        cx.notify();
        if title {
            cx.emit(TerminalEvent::TitleChanged);
        }
        if exited {
            cx.emit(TerminalEvent::Exited);
        }
    }

    /// Records where the grid is drawn and fits the shell to it.
    fn set_layout(&mut self, layout: Layout) {
        self.layout = Some(layout);
        if let Ok(core) = &mut self.core {
            core.resize(TerminalSize {
                cols: layout.cols as u16,
                rows: layout.rows as u16,
                cell_width: f32::from(layout.cell.width) as u16,
                cell_height: f32::from(layout.cell.height) as u16,
            });
        }
    }

    /// The viewport cell under `position`, and which half of it.
    fn cell_at(&self, position: Point<Pixels>) -> Option<(usize, usize, Side)> {
        let l = self.layout?;
        let x = f32::from(position.x - l.origin.x) / f32::from(l.cell.width);
        let y = f32::from(position.y - l.origin.y) / f32::from(l.cell.height);
        let col = (x.max(0.) as usize).min(l.cols.saturating_sub(1));
        let row = (y.max(0.) as usize).min(l.rows.saturating_sub(1));
        let side = if x >= l.cols as f32 || x.fract() >= 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        Some((col, row, side))
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Ok(core) = &self.core else {
            return;
        };
        let keystroke = &event.keystroke;
        let m = &keystroke.modifiers;
        let mode = core.mode();
        // Shift+PageUp/PageDown page through the scrollback.
        if m.shift && !m.control && !m.alt && !m.platform && !mode.contains(TermMode::ALT_SCREEN) {
            let page = i32::from(core.size().rows.max(2) - 1);
            let lines = match keystroke.key.as_str() {
                "pageup" => Some(page),
                "pagedown" => Some(-page),
                _ => None,
            };
            if let Some(lines) = lines {
                core.scroll(lines);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let bytes = match &keystroke.key_char {
            Some(text) if event.prefer_character_input => {
                Some(Cow::Owned(text.clone().into_bytes()))
            }
            _ => keys::to_esc(keystroke, mode, keys::ALT_IS_META),
        };
        if let Some(bytes) = bytes {
            core.input(bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let Some((col, row, side)) = self.cell_at(event.position) else {
            return;
        };
        if event.button == MouseButton::Left
            && is_link_modifier(&event.modifiers)
            && let Some(link) = self.link_at(col, row)
        {
            crate::launch::open_url(&link.uri);
            return;
        }
        let Ok(core) = &self.core else {
            return;
        };
        let mode = core.mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            if let Some(report) = mouse::report(
                MouseAction::Press(event.button),
                (col, row),
                event.modifiers,
                mode,
            ) {
                core.write(report);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let ty = match event.click_count {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let mut term = core.lock();
        let point = grid_point(&term, col, row);
        term.selection = Some(Selection::new(ty, point, side));
        drop(term);
        self.selecting = true;
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Ok(core) = &self.core else {
            return;
        };
        if self.selecting && event.button == MouseButton::Left {
            self.selecting = false;
            let mut term = core.lock();
            if term.selection.as_ref().is_some_and(Selection::is_empty) {
                term.selection = None;
            }
            cx.notify();
            return;
        }
        let mode = core.mode();
        if mode.intersects(TermMode::MOUSE_MODE)
            && !event.modifiers.shift
            && let Some((col, row, _)) = self.cell_at(event.position)
            && let Some(report) = mouse::report(
                MouseAction::Release(event.button),
                (col, row),
                event.modifiers,
                mode,
            )
        {
            core.write(report);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.mouse_position = Some(event.position);
        self.update_hovered_link(event.modifiers, cx);
        if self.selecting {
            return;
        }
        let (Ok(core), Some((col, row, _))) = (&self.core, self.cell_at(event.position)) else {
            return;
        };
        let mode = core.mode();
        if mode.intersects(TermMode::MOUSE_MODE)
            && !event.modifiers.shift
            && self.reported_cell != Some((col, row))
            && let Some(report) = mouse::report(
                MouseAction::Move(event.pressed_button),
                (col, row),
                event.modifiers,
                mode,
            )
        {
            core.write(report);
            self.reported_cell = Some((col, row));
        }
    }

    /// Extends the selection to the pointer, wherever it is in the window.
    fn drag_selection(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        let (Ok(core), Some((col, row, side))) = (&self.core, self.cell_at(position)) else {
            return;
        };
        let mut term = core.lock();
        let point = grid_point(&term, col, row);
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
        drop(term);
        cx.notify();
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (Ok(core), Some(layout)) = (&self.core, self.layout) else {
            return;
        };
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / f32::from(layout.cell.height),
            ScrollDelta::Pages(delta) => delta.y * layout.rows as f32,
        };
        self.scroll_remainder += lines;
        let whole = self.scroll_remainder.trunc();
        self.scroll_remainder -= whole;
        let lines = whole as i32;
        cx.stop_propagation();
        if lines == 0 {
            return;
        }
        let mode = core.mode();
        let up = lines > 0;
        let count = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let Some((col, row, _)) = self.cell_at(event.position) else {
                return;
            };
            let action = if up {
                MouseAction::WheelUp
            } else {
                MouseAction::WheelDown
            };
            if let Some(report) = mouse::report(action, (col, row), event.modifiers, mode) {
                core.write(report.repeat(count));
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !event.modifiers.shift
        {
            // Full-screen programs without mouse support scroll with arrows.
            let arrow = match (up, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            core.write(arrow.repeat(count).into_bytes());
        } else {
            core.scroll(lines);
            cx.notify();
        }
    }

    fn link_at(&mut self, col: usize, row: usize) -> Option<Link> {
        let core = self.core.as_ref().ok()?;
        let term = core.lock();
        let point = grid_point(&term, col, row);
        links::link_at(&term, point, &mut self.link_regex)
    }

    fn update_hovered_link(&mut self, modifiers: Modifiers, cx: &mut Context<Self>) {
        let link = if is_link_modifier(&modifiers) {
            self.mouse_position
                .and_then(|position| self.cell_at(position))
                .and_then(|(col, row, _)| self.link_at(col, row))
        } else {
            None
        };
        if link != self.hovered_link {
            self.hovered_link = link;
            cx.notify();
        }
    }

    fn copy(&mut self, _: &TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Ok(core) = &self.core
            && let Some(text) = core.selection_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        if let Ok(core) = &self.core
            && let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
        {
            core.paste(&text);
            cx.notify();
        }
    }

    /// The grid, measured and laid out on every frame.
    fn grid(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (family, font_size) = font::resolved(cx);
        let style = FrameStyle {
            font: Font {
                family,
                features: FontFeatures::disable_ligatures(),
                fallbacks: None,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            font_size,
            palette: self.palette.clone(),
            selection: theme.selection,
            focused: self.focus_handle.is_focused(window),
            link: self.hovered_link.as_ref().map(|l| l.range.clone()),
        };
        let entity = cx.entity();
        let drag = entity.downgrade();
        canvas(
            move |bounds, window, cx| {
                let text_system = window.text_system().clone();
                let font_id = text_system.resolve_font(&style.font);
                let cell_width = text_system
                    .advance(font_id, style.font_size, 'm')
                    .map(|advance| advance.width)
                    .unwrap_or(style.font_size * 0.6);
                let cell_height = gpui_kit::px((f32::from(style.font_size) * LINE_HEIGHT).round());
                let fit =
                    |space: Pixels, cell: Pixels| (f32::from(space) / f32::from(cell)).floor();
                let layout = Layout {
                    origin: bounds.origin,
                    cell: size(cell_width, cell_height),
                    cols: fit(bounds.size.width, cell_width).max(2.) as usize,
                    rows: fit(bounds.size.height, cell_height).max(1.) as usize,
                };
                entity.update(cx, |view, _| view.set_layout(layout));
                let view = entity.read(cx);
                match &view.core {
                    Ok(core) => build_frame(&core.lock(), &style, layout, window),
                    Err(_) => Frame::default(),
                }
            },
            move |_, frame, window, cx| {
                for (bounds, color) in &frame.rects {
                    window.paint_quad(fill(*bounds, *color));
                }
                for (origin, line) in &frame.lines {
                    line.paint(
                        *origin,
                        frame.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
                }
                if let Some(cursor) = frame.cursor {
                    window.paint_quad(cursor);
                }
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.pressed_button == Some(MouseButton::Left)
                    {
                        drag.update(cx, |view, cx| view.drag_selection(event.position, cx))
                            .ok();
                    }
                });
            },
        )
        .size_full()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        self.palette = theme_palette(cx);
        let root = div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .flex_1()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(self.palette.background);
        if let Some(starting) = &self.starting {
            let theme = cx.theme();
            return root
                .child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .p_4()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(gpui_kit::component::spinner::Spinner::new().small())
                        .child(starting.clone()),
                )
                .into_any_element();
        }
        if let Err(err) = &self.core {
            let theme = cx.theme();
            return root
                .child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .p_4()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Couldn't start the terminal")
                        .child(div().text_xs().child(err.clone())),
                )
                .into_any_element();
        }
        let grid = self.grid(window, cx);
        root.cursor(if self.hovered_link.is_some() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        })
        .pl_2()
        .pt_1()
        .on_key_down(cx.listener(Self::key_down))
        .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
            this.update_hovered_link(event.modifiers, cx)
        }))
        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
        .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
        .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
        .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
        .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
        .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
        .on_mouse_move(cx.listener(Self::mouse_move))
        .on_scroll(cx.listener(Self::scroll_wheel))
        .on_action(cx.listener(Self::copy))
        .on_action(cx.listener(Self::paste))
        // The Edit menu's Copy and Paste, which macOS sends for Cmd+C/V.
        .on_action(
            cx.listener(|this, _: &input::Copy, window, cx| this.copy(&TerminalCopy, window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &input::Paste, window, cx| {
                this.paste(&TerminalPaste, window, cx)
            }),
        )
        .child(grid)
        .into_any_element()
    }
}

fn theme_palette(cx: &App) -> Palette {
    let theme = cx.theme();
    Palette::new(theme.is_dark(), theme.foreground, theme.background)
}

/// Cmd on macOS, Ctrl elsewhere.
fn is_link_modifier(modifiers: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.control
    }
}

/// The grid point shown at viewport cell `(col, row)`.
fn grid_point<T>(term: &Term<T>, col: usize, row: usize) -> GridPoint {
    let offset = term.grid().display_offset() as i32;
    GridPoint::new(Line(row as i32 - offset), Column(col))
}

/// What a frame needs from the view and theme.
struct FrameStyle {
    font: Font,
    font_size: Pixels,
    palette: Palette,
    selection: Hsla,
    focused: bool,
    link: Option<std::ops::RangeInclusive<GridPoint>>,
}

/// A frame's backgrounds, shaped text and cursor, ready to paint.
#[derive(Default)]
struct Frame {
    rects: Vec<(Bounds<Pixels>, Hsla)>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    line_height: Pixels,
}

#[derive(Clone, PartialEq)]
struct RunStyle {
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: Option<UnderlineStyle>,
    strikethrough: Option<StrikethroughStyle>,
}

/// Adjacent cells of one row drawn as one piece of text.
struct Run {
    row: usize,
    col: usize,
    cells: usize,
    text: String,
    style: RunStyle,
    /// Ends in a wide character; the next cell starts a new run.
    wide: bool,
}

/// One background color across adjacent cells of a row.
struct Rect {
    row: usize,
    col: usize,
    cells: usize,
    color: Hsla,
}

fn build_frame(
    term: &Term<EventProxy>,
    style: &FrameStyle,
    layout: Layout,
    window: &mut Window,
) -> Frame {
    let content = term.renderable_content();
    let set = content.colors;
    let default_bg = colors::default_background(set, &style.palette);
    let offset = content.display_offset;
    let cursor = content.cursor;
    let cursor_cell = point_to_viewport(offset, cursor.point).filter(|p| p.line < layout.rows);
    let block_cursor = style.focused && cursor.shape == CursorShape::Block;

    let mut rects: Vec<Rect> = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    for indexed in content.display_iter {
        let cell = indexed.cell;
        let point = indexed.point;
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        let row = (point.line.0 + offset as i32) as usize;
        let col = point.column.0;
        let cells = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let (mut fg, mut bg) =
            colors::cell_colors(cell.fg, cell.bg, cell.flags, set, &style.palette);
        let at_cursor = cursor_cell.is_some_and(|p| p.line == row && p.column.0 == col);
        if at_cursor && block_cursor {
            fg = bg;
            bg = style.palette.cursor;
        } else if content.selection.is_some_and(|s| s.contains(point)) {
            bg = style.selection;
        }
        if bg != default_bg {
            match rects.last_mut() {
                Some(r) if r.row == row && r.col + r.cells == col && r.color == bg => {
                    r.cells += cells
                }
                _ => rects.push(Rect {
                    row,
                    col,
                    cells,
                    color: bg,
                }),
            }
        }

        let linked = style.link.as_ref().is_some_and(|l| l.contains(&point));
        let run_style = RunStyle {
            color: fg,
            bold: cell.flags.contains(Flags::BOLD),
            italic: cell.flags.contains(Flags::ITALIC),
            underline: (linked || cell.flags.intersects(Flags::ALL_UNDERLINES)).then(|| {
                UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: cell.flags.contains(Flags::UNDERCURL),
                }
            }),
            strikethrough: cell
                .flags
                .contains(Flags::STRIKEOUT)
                .then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(fg),
                }),
        };
        let continues = runs.last().is_some_and(|r| {
            r.row == row && r.col + r.cells == col && !r.wide && cells == 1 && r.style == run_style
        });
        if !continues {
            runs.push(Run {
                row,
                col,
                cells: 0,
                text: String::new(),
                style: run_style,
                wide: false,
            });
        }
        let run = runs.last_mut().expect("a run was just pushed");
        run.text.push(cell.c);
        if let Some(zerowidth) = cell.zerowidth() {
            run.text.extend(zerowidth);
        }
        run.cells += cells;
        run.wide = cells == 2;
    }

    let cell = layout.cell;
    let at = |row: usize, col: usize| {
        layout.origin + point(cell.width * col as f32, cell.height * row as f32)
    };
    let mut frame = Frame {
        line_height: cell.height,
        ..Frame::default()
    };
    frame.rects = rects
        .into_iter()
        .map(|r| {
            let bounds = Bounds::new(
                at(r.row, r.col),
                size(cell.width * r.cells as f32, cell.height),
            );
            (bounds, r.color)
        })
        .collect();
    let text_system = window.text_system().clone();
    for run in runs {
        let decorated = run.style.underline.is_some() || run.style.strikethrough.is_some();
        if !decorated && run.text.chars().all(|c| c == ' ') {
            continue;
        }
        let font = Font {
            weight: if run.style.bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            },
            style: if run.style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            ..style.font.clone()
        };
        let text_run = TextRun {
            len: run.text.len(),
            font,
            color: run.style.color,
            background_color: None,
            underline: run.style.underline,
            strikethrough: run.style.strikethrough,
        };
        // Forcing the cell width keeps fallback glyphs on the grid.
        let line = text_system.shape_line(
            run.text.into(),
            style.font_size,
            &[text_run],
            Some(cell.width),
        );
        frame.lines.push((at(run.row, run.col), line));
    }

    if let Some(p) = cursor_cell
        && cursor.shape != CursorShape::Hidden
        && !block_cursor
    {
        let origin = at(p.line, p.column.0);
        let wide = term.grid()[cursor.point].flags.contains(Flags::WIDE_CHAR);
        let width = if wide { cell.width * 2. } else { cell.width };
        let color = style.palette.cursor;
        frame.cursor = Some(match (style.focused, cursor.shape) {
            (true, CursorShape::Beam) => {
                fill(Bounds::new(origin, size(px(2.), cell.height)), color)
            }
            (true, CursorShape::Underline) => fill(
                Bounds::new(
                    point(origin.x, origin.y + cell.height - px(2.)),
                    size(width, px(2.)),
                ),
                color,
            ),
            _ => outline(
                Bounds::new(origin, size(width, cell.height)),
                color,
                BorderStyle::Solid,
            ),
        });
    }
    frame
}
