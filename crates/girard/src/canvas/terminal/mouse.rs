//! Mouse reports for programs that asked for the mouse (vim, htop, …), in
//! SGR or the legacy X10 encoding.

use alacritty_terminal::term::TermMode;
use gpui_kit::{Modifiers, MouseButton};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press(MouseButton),
    Release(MouseButton),
    /// The pointer moved, with this button held.
    Move(Option<MouseButton>),
    WheelUp,
    WheelDown,
}

/// The report for `action` at the 0-based viewport cell `(col, row)`, or
/// `None` when the terminal's mode doesn't ask for it.
pub fn report(
    action: MouseAction,
    (col, row): (usize, usize),
    modifiers: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let wanted = match action {
        MouseAction::Move(None) => mode.contains(TermMode::MOUSE_MOTION),
        MouseAction::Move(Some(_)) => {
            mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG)
        }
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !wanted {
        return None;
    }
    let mut code = match action {
        MouseAction::Press(button) | MouseAction::Release(button) => button_code(button)?,
        MouseAction::Move(button) => 32 + button.map_or(Some(3), button_code)?,
        MouseAction::WheelUp => 64,
        MouseAction::WheelDown => 65,
    };
    code += 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let release = matches!(action, MouseAction::Release(_));
    let (x, y) = (col + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }
    // X10 can't say which button was released, and only reaches cell 223.
    if release {
        code = (code & !3) | 3;
    }
    let encode = |n: usize| u8::try_from(n + 32).ok().filter(|b| *b < 255);
    Some(vec![0x1b, b'[', b'M', code + 32, encode(x)?, encode(y)?])
}

fn button_code(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: MouseButton = MouseButton::Left;

    #[::core::prelude::v1::test]
    fn sgr_reports() {
        let mode = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let none = Modifiers::default();
        assert_eq!(
            report(MouseAction::Press(LEFT), (0, 0), none, mode),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(
            report(MouseAction::Release(MouseButton::Right), (9, 4), none, mode),
            Some(b"\x1b[<2;10;5m".to_vec())
        );
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            report(MouseAction::WheelDown, (300, 2), ctrl, mode),
            Some(b"\x1b[<81;301;3M".to_vec())
        );
        // Motion needs its own mode.
        assert_eq!(
            report(MouseAction::Move(Some(LEFT)), (1, 1), none, mode),
            None
        );
        assert_eq!(
            report(
                MouseAction::Move(Some(LEFT)),
                (1, 1),
                none,
                mode | TermMode::MOUSE_DRAG
            ),
            Some(b"\x1b[<32;2;2M".to_vec())
        );
    }

    #[::core::prelude::v1::test]
    fn x10_reports() {
        let mode = TermMode::MOUSE_REPORT_CLICK;
        let none = Modifiers::default();
        assert_eq!(
            report(MouseAction::Press(LEFT), (0, 0), none, mode),
            Some(vec![0x1b, b'[', b'M', 32, 33, 33])
        );
        assert_eq!(
            report(MouseAction::Release(LEFT), (2, 0), none, mode),
            Some(vec![0x1b, b'[', b'M', 35, 35, 33])
        );
        assert_eq!(
            report(MouseAction::WheelUp, (0, 0), none, mode),
            Some(vec![0x1b, b'[', b'M', 96, 33, 33])
        );
        assert_eq!(report(MouseAction::Press(LEFT), (300, 0), none, mode), None);
        assert_eq!(
            report(MouseAction::Press(LEFT), (0, 0), none, TermMode::NONE),
            None
        );
    }
}
