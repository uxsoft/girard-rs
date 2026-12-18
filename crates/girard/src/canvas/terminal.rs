//! The canvas's Terminal tool: a shell in a pseudo-terminal, emulated by
//! `alacritty_terminal` (the engine Zed's terminal uses) and drawn by
//! [`view::TerminalView`].
//!
//! This module is the engine half and stays free of GPUI: it starts the shell,
//! owns the emulator state, and turns the emulator's events into replies to
//! the shell or effects for the view.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, Notify as _, OnResize as _, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, Msg, Notifier};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::{App, NoAction};

pub mod colors;
pub mod font;
pub mod keys;
pub mod links;
pub mod mouse;
pub mod view;

pub use tty::Shell;

gpui_kit::actions!(terminal, [TerminalCopy, TerminalPaste]);

/// The key context of a focused terminal.
pub const CONTEXT: &str = "Terminal";

/// Copies the selection; Ctrl+C itself belongs to the shell outside macOS.
pub const COPY_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-c"
} else {
    "ctrl-shift-c"
};
pub const PASTE_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-v"
} else {
    "ctrl-shift-v"
};

/// Lines of scrollback kept per terminal.
const SCROLLBACK: usize = 10_000;

/// Binds the terminal's keys. `app_keys` are Girard's own global shortcuts;
/// outside macOS they are Ctrl chords the shell needs (Ctrl+B, Ctrl+K, …), so
/// a focused terminal lets them through.
pub fn init(cx: &mut App, app_keys: &[&str]) {
    let mut bindings = vec![
        crate::key_binding(cx, COPY_KEY, TerminalCopy, Some(CONTEXT)),
        crate::key_binding(cx, PASTE_KEY, TerminalPaste, Some(CONTEXT)),
    ];
    if !cfg!(target_os = "macos") {
        bindings.extend(
            app_keys
                .iter()
                .map(|key| crate::key_binding(cx, key, NoAction, Some(CONTEXT))),
        );
    }
    cx.bind_keys(bindings);
}

/// Forwards the emulator's events to the view.
#[derive(Clone)]
pub struct EventProxy(UnboundedSender<Event>);

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let _ = self.0.unbounded_send(event);
    }
}

/// The grid in cells, and the cell in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        }
    }
}

impl Dimensions for TerminalSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.rows as usize
    }

    fn columns(&self) -> usize {
        self.cols as usize
    }
}

impl From<TerminalSize> for WindowSize {
    fn from(size: TerminalSize) -> Self {
        Self {
            num_lines: size.rows,
            num_cols: size.cols,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        }
    }
}

/// What the view does after an emulator event.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// The shell set the clipboard (OSC 52).
    Clipboard(String),
    TitleChanged,
    Exited,
}

/// A running shell and its emulator. Dropping it ends the shell.
pub struct TerminalCore {
    term: Arc<FairMutex<Term<EventProxy>>>,
    notifier: Notifier,
    size: TerminalSize,
    title: Option<String>,
    #[cfg(unix)]
    foreground: Option<Foreground>,
}

/// What a terminal's input goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub enum InFront {
    /// The shell at its prompt, or nothing: the shell is gone.
    Shell,
    /// A program the shell runs, by its process group.
    Program(u32),
    /// It can't be told from outside a container, nor on Windows.
    Unknown,
}

/// Tells which process group a PTY's input goes to.
#[cfg(unix)]
struct Foreground {
    /// The PTY's controlling end, beside the event loop's.
    pty: std::fs::File,
    /// What the PTY started: the shell, or `login` around it on macOS.
    child: u32,
}

#[cfg(unix)]
impl Foreground {
    /// The program the shell runs, unless it is at its prompt.
    fn program(&self) -> Option<u32> {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the descriptor stays open for as long as `pty` lives.
        let group = unsafe { libc::tcgetpgrp(self.pty.as_raw_fd()) };
        // No group: the shell is gone.
        let group = u32::try_from(group).ok().filter(|group| *group > 0)?;
        // `login` starts the shell as a process of its own.
        let shell = group == self.child
            || (cfg!(target_os = "macos") && parent_of(group) == Some(self.child));
        (!shell).then_some(group)
    }
}

/// The parent of process `pid`.
#[cfg(unix)]
fn parent_of(pid: u32) -> Option<u32> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    Some(system.process(pid)?.parent()?.as_u32())
}

impl TerminalCore {
    /// Starts `shell` (the user's login shell when `None`) in `cwd`, with
    /// `env` set on it.
    pub fn spawn_with_env(
        cwd: &Path,
        shell: Option<Shell>,
        size: TerminalSize,
        env: Vec<(String, String)>,
    ) -> anyhow::Result<(Self, UnboundedReceiver<Event>)> {
        let (tx, rx) = unbounded();
        let mut env: HashMap<String, String> = env.into_iter().collect();
        env.extend([
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("TERM_PROGRAM".into(), "Girard".into()),
        ]);
        let proxy = EventProxy(tx);
        let options = tty::Options {
            shell,
            working_directory: Some(cwd.to_path_buf()),
            // Show what the shell printed last before it exits.
            drain_on_exit: true,
            env,
            #[cfg(target_os = "windows")]
            escape_args: true,
        };
        let pty = tty::new(&options, size.into(), 0)?;
        #[cfg(unix)]
        let foreground = pty.file().try_clone().ok().map(|file| Foreground {
            pty: file,
            child: pty.child().id(),
        });
        let config = Config {
            scrolling_history: SCROLLBACK,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, proxy.clone())));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, true, false)?;
        let notifier = Notifier(event_loop.channel());
        // The loop owns the PTY; it ends, and the shell with it, on shutdown.
        event_loop.spawn();
        Ok((
            Self {
                term,
                notifier,
                size,
                title: None,
                #[cfg(unix)]
                foreground,
            },
            rx,
        ))
    }

    pub fn lock(&self) -> impl std::ops::DerefMut<Target = Term<EventProxy>> + '_ {
        self.term.lock()
    }

    pub fn size(&self) -> TerminalSize {
        self.size
    }

    pub fn mode(&self) -> TermMode {
        *self.lock().mode()
    }

    /// Whether the shell is running a program: one in the foreground or, all
    /// that shows from inside a container and on Windows, a full-screen one.
    pub fn runs_program(&self) -> bool {
        matches!(self.in_front(), InFront::Program(_)) || self.mode().contains(TermMode::ALT_SCREEN)
    }

    /// What input goes to. For a container's shell this is about podman's
    /// client instead.
    pub fn in_front(&self) -> InFront {
        #[cfg(unix)]
        if let Some(foreground) = &self.foreground {
            return foreground
                .program()
                .map_or(InFront::Shell, InFront::Program);
        }
        InFront::Unknown
    }

    /// The title the shell set, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref().filter(|t| !t.trim().is_empty())
    }

    /// Sends bytes to the shell as they are.
    pub fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        self.notifier.notify(bytes);
    }

    /// Sends what the user typed: back to the prompt, selection cleared.
    pub fn input(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        {
            let mut term = self.lock();
            term.scroll_display(Scroll::Bottom);
            term.selection = None;
        }
        self.write(bytes);
    }

    /// Pastes `text`, bracketed when the shell asked for it.
    pub fn paste(&self, text: &str) {
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.input(paste_bytes(text, bracketed));
    }

    pub fn resize(&mut self, size: TerminalSize) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.notifier.on_resize(size.into());
        self.lock().resize(size);
    }

    /// Scrolls the scrollback by `lines`; positive goes back in history.
    pub fn scroll(&self, lines: i32) {
        self.lock().scroll_display(Scroll::Delta(lines));
    }

    pub fn selection_text(&self) -> Option<String> {
        self.lock()
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Answers what the emulator can't on its own; colors come from `palette`.
    pub fn handle_event(&mut self, event: Event, palette: &colors::Palette) -> Effect {
        match event {
            Event::PtyWrite(text) => self.write(text.into_bytes()),
            Event::ColorRequest(index, format) => {
                let set = self.lock().colors()[index];
                let rgb = set.unwrap_or_else(|| palette.rgb(index));
                self.write(format(rgb).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => self.write(format(self.size.into()).into_bytes()),
            Event::Title(title) => {
                self.title = Some(title);
                return Effect::TitleChanged;
            }
            Event::ResetTitle => {
                self.title = None;
                return Effect::TitleChanged;
            }
            Event::ClipboardStore(_, text) => return Effect::Clipboard(text),
            Event::Exit | Event::ChildExit(_) => return Effect::Exited,
            // Never hand the clipboard to programs in the terminal.
            Event::ClipboardLoad(..)
            | Event::Bell
            | Event::Wakeup
            | Event::MouseCursorDirty
            | Event::CursorBlinkingChange => {}
        }
        Effect::None
    }
}

impl Drop for TerminalCore {
    fn drop(&mut self) {
        let _ = self.notifier.0.send(Msg::Shutdown);
    }
}

/// What pasting `text` sends: bracketed pastes can't contain the closing
/// bracket; plain pastes end lines with Enter.
fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let body = text.replace('\x1b', "");
        format!("\x1b[200~{body}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::index::{Column, Line, Point};
    use futures::StreamExt as _;
    use std::time::{Duration, Instant};

    #[::core::prelude::v1::test]
    fn pastes_are_bracketed_on_request() {
        assert_eq!(paste_bytes("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            paste_bytes("x\x1b[201~y", true),
            b"\x1b[200~x[201~y\x1b[201~".to_vec()
        );
    }

    /// The visible screen as text, one line per row.
    fn screen(core: &TerminalCore) -> String {
        let term = core.lock();
        let last = Point::new(
            Line(term.screen_lines() as i32 - 1),
            Column(term.columns() - 1),
        );
        term.bounds_to_string(Point::new(Line(0), Column(0)), last)
    }

    #[cfg(unix)]
    #[::core::prelude::v1::test]
    fn runs_a_shell_in_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let shell = Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), "pwd; printf 'girard-ok'; sleep 0.2".into()],
        );
        let (mut core, mut rx) =
            TerminalCore::spawn_with_env(&cwd, Some(shell), TerminalSize::default(), Vec::new())
                .expect("spawn the shell");
        let palette = colors::Palette::new(true, Default::default(), Default::default());
        let (tx, events) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Some(event) = futures::executor::block_on(rx.next()) {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut exited = false;
        while let Ok(event) =
            events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if core.handle_event(event, &palette) == Effect::Exited {
                exited = true;
                break;
            }
        }
        assert!(exited, "the shell exits");
        let text = screen(&core);
        assert!(text.contains(&cwd.display().to_string()), "{text}");
        assert!(text.contains("girard-ok"), "{text}");
    }
}
