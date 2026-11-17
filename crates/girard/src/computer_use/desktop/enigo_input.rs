//! Input through enigo: CGEvent on macOS, SendInput on Windows, XTest on X11.

use enigo::{Axis, Coordinate, Direction, Enigo, Keyboard as _, Mouse as _, Settings};

use super::{Button, Input};
use crate::computer_use::keys::{Key, Modifier};

pub struct EnigoInput(Enigo);

impl EnigoInput {
    pub fn open() -> Result<Self, String> {
        let settings = Settings {
            // Girard shows its own instructions for macOS permissions.
            open_prompt_to_get_permissions: false,
            // On macOS releasing a held character looks its key up in the
            // keyboard layout: `Drop` does it on the main queue instead.
            release_keys_when_dropped: !cfg!(target_os = "macos"),
            ..Settings::default()
        };
        Enigo::new(&settings)
            .map(Self)
            .map_err(|e| format!("Girard couldn't control the mouse and keyboard: {e}"))
    }

    pub fn input(&mut self, input: &Input) -> Result<(), String> {
        let result = if is_keyboard(input) {
            on_main_queue(|| Self::send(&mut self.0, input))
        } else {
            Self::send(&mut self.0, input)
        };
        result.map_err(|e| format!("The input didn't go through: {e}"))
    }

    /// Sends `input` from the calling thread.
    fn send(enigo: &mut Enigo, input: &Input) -> enigo::InputResult<()> {
        match input {
            Input::Move { x, y } => {
                enigo.move_mouse(x.round() as i32, y.round() as i32, Coordinate::Abs)
            }
            Input::Button { button, down } => enigo.button(
                match button {
                    Button::Left => enigo::Button::Left,
                    Button::Right => enigo::Button::Right,
                    Button::Middle => enigo::Button::Middle,
                },
                direction(*down),
            ),
            Input::Scroll { dx, dy } => {
                let vertical = if *dy != 0 {
                    enigo.scroll(*dy, Axis::Vertical)
                } else {
                    Ok(())
                };
                vertical.and_then(|()| {
                    if *dx != 0 {
                        enigo.scroll(*dx, Axis::Horizontal)
                    } else {
                        Ok(())
                    }
                })
            }
            Input::Modifier { modifier, down } => enigo.key(
                match modifier {
                    Modifier::Ctrl => enigo::Key::Control,
                    Modifier::Shift => enigo::Key::Shift,
                    Modifier::Alt => enigo::Key::Alt,
                    Modifier::Meta => enigo::Key::Meta,
                },
                direction(*down),
            ),
            Input::Key { key, down } => enigo.key(enigo_key(*key), direction(*down)),
            Input::Text(text) => enigo.text(text),
        }
    }
}

/// Releases the keys a session ended with held, as enigo would itself.
#[cfg(target_os = "macos")]
impl Drop for EnigoInput {
    fn drop(&mut self) {
        let enigo = &mut self.0;
        on_main_queue(|| {
            let (keys, keycodes) = enigo.held();
            for key in keys {
                enigo.key(key, Direction::Release).ok();
            }
            for keycode in keycodes {
                enigo.raw(keycode, Direction::Release).ok();
            }
        });
    }
}

/// Keys and text, which enigo may resolve through the keyboard layout.
/// Modifiers have keys of their own.
fn is_keyboard(input: &Input) -> bool {
    matches!(input, Input::Key { .. } | Input::Text(_))
}

/// Runs `f` on the main queue and waits for it. enigo finds a character's
/// key through the keyboard layout (Text Input Sources), which macOS 27
/// lets only the main queue read: off it, the process is killed. It can't
/// deadlock: this runs on the computer use worker, never the main thread,
/// and the main thread never waits for the worker.
#[cfg(target_os = "macos")]
fn on_main_queue<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    if objc2::MainThreadMarker::new().is_some() {
        return f();
    }
    let mut out = None;
    dispatch2::DispatchQueue::main().exec_sync(|| out = Some(f()));
    out.expect("the main queue ran the input")
}

#[cfg(not(target_os = "macos"))]
fn on_main_queue<T>(f: impl FnOnce() -> T) -> T {
    f()
}

fn direction(down: bool) -> Direction {
    if down {
        Direction::Press
    } else {
        Direction::Release
    }
}

fn enigo_key(key: Key) -> enigo::Key {
    use enigo::Key as E;
    match key {
        Key::Char(c) => E::Unicode(c),
        Key::Enter => E::Return,
        Key::Tab => E::Tab,
        Key::Escape => E::Escape,
        Key::Backspace => E::Backspace,
        Key::Delete => E::Delete,
        Key::Space => E::Space,
        Key::Up => E::UpArrow,
        Key::Down => E::DownArrow,
        Key::Left => E::LeftArrow,
        Key::Right => E::RightArrow,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::F(n) => [
            E::F1,
            E::F2,
            E::F3,
            E::F4,
            E::F5,
            E::F6,
            E::F7,
            E::F8,
            E::F9,
            E::F10,
            E::F11,
            E::F12,
        ][usize::from(n.clamp(1, 12)) - 1],
    }
}
