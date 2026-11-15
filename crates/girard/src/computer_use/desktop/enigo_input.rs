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
            ..Settings::default()
        };
        Enigo::new(&settings)
            .map(Self)
            .map_err(|e| format!("Girard couldn't control the mouse and keyboard: {e}"))
    }

    pub fn input(&mut self, input: &Input) -> Result<(), String> {
        let enigo = &mut self.0;
        let result = match input {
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
        };
        result.map_err(|e| format!("The input didn't go through: {e}"))
    }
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
