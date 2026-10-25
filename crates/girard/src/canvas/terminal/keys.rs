//! What a keystroke sends to the shell, in xterm's encoding.

use std::borrow::Cow;

use alacritty_terminal::term::TermMode;
use gpui_kit::Keystroke;

/// Whether Alt sends an Escape prefix (Meta). macOS keeps Option for typing
/// characters like `ß`.
pub const ALT_IS_META: bool = !cfg!(target_os = "macos");

/// The bytes for `keystroke`, or `None` when the terminal doesn't take it
/// (Cmd chords, unknown keys).
pub fn to_esc(
    keystroke: &Keystroke,
    mode: TermMode,
    alt_is_meta: bool,
) -> Option<Cow<'static, [u8]>> {
    let m = &keystroke.modifiers;
    if m.platform {
        return None;
    }
    let meta = m.alt && alt_is_meta;
    // xterm's modifier parameter: 1 + Shift + 2·Alt + 4·Ctrl.
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let fixed: Option<&'static [u8]> = match keystroke.key.as_str() {
        "enter" if meta => Some(b"\x1b\r"),
        "enter" => Some(b"\r"),
        "tab" if m.shift => Some(b"\x1b[Z"),
        "tab" => Some(b"\t"),
        "escape" => Some(b"\x1b"),
        "backspace" if m.control => Some(b"\x08"),
        "backspace" if meta => Some(b"\x1b\x7f"),
        "backspace" => Some(b"\x7f"),
        "space" if m.control => Some(b"\0"),
        "space" if meta => Some(b"\x1b "),
        _ => None,
    };
    if let Some(bytes) = fixed {
        return Some(Cow::Borrowed(bytes));
    }

    let cursor = match keystroke.key.as_str() {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(letter) = cursor {
        return Some(owned(if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}")
        } else if app_cursor {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        }));
    }

    let tilde = match keystroke.key.as_str() {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    };
    if let Some(code) = tilde {
        return Some(owned(if modifier > 1 {
            format!("\x1b[{code};{modifier}~")
        } else {
            format!("\x1b[{code}~")
        }));
    }

    let ss3 = match keystroke.key.as_str() {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    };
    if let Some(letter) = ss3 {
        return Some(owned(if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}")
        } else {
            format!("\x1bO{letter}")
        }));
    }

    let mut key = keystroke.key.chars();
    let single = key.next().filter(|_| key.as_str().is_empty());
    if m.control {
        let control = single.and_then(control_byte)?;
        return Some(if meta {
            Cow::Owned(vec![0x1b, control])
        } else {
            Cow::Owned(vec![control])
        });
    }

    let text = match (&keystroke.key_char, single) {
        // Meta keeps the key itself: Alt+B is ESC b, whatever Alt would type.
        (_, Some(c)) if meta => {
            if m.shift {
                c.to_uppercase().collect()
            } else {
                c.to_string()
            }
        }
        (Some(text), _) => text.clone(),
        (None, Some(c)) if m.shift => c.to_uppercase().collect(),
        (None, Some(c)) => c.to_string(),
        (None, None) => return None,
    };
    if text.is_empty() {
        return None;
    }
    Some(owned(if meta { format!("\x1b{text}") } else { text }))
}

fn owned(text: String) -> Cow<'static, [u8]> {
    Cow::Owned(text.into_bytes())
}

/// The C0 control code Ctrl+`key` sends, if any.
fn control_byte(key: char) -> Option<u8> {
    Some(match key.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | '2' | ' ' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Modifiers;

    fn key(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        }
    }

    fn send(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
        to_esc(keystroke, mode, true).map(Cow::into_owned)
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            control: true,
            ..Default::default()
        }
    }

    fn alt() -> Modifiers {
        Modifiers {
            alt: true,
            ..Default::default()
        }
    }

    #[::core::prelude::v1::test]
    fn control_chords_send_c0_codes() {
        let none = TermMode::NONE;
        assert_eq!(send(&key("c", None, ctrl()), none), Some(vec![3]));
        assert_eq!(send(&key("a", None, ctrl()), none), Some(vec![1]));
        assert_eq!(send(&key("[", None, ctrl()), none), Some(vec![0x1b]));
        assert_eq!(send(&key("space", None, ctrl()), none), Some(vec![0]));
        assert_eq!(send(&key("backspace", None, ctrl()), none), Some(vec![8]));
        assert_eq!(send(&key("f13", None, ctrl()), none), None);
    }

    #[::core::prelude::v1::test]
    fn arrows_follow_cursor_mode_and_modifiers() {
        let none = Modifiers::default();
        assert_eq!(
            send(&key("up", None, none), TermMode::NONE),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            send(&key("up", None, none), TermMode::APP_CURSOR),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            send(&key("left", None, ctrl()), TermMode::APP_CURSOR),
            Some(b"\x1b[1;5D".to_vec())
        );
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            send(&key("end", None, shift), TermMode::NONE),
            Some(b"\x1b[1;2F".to_vec())
        );
    }

    #[::core::prelude::v1::test]
    fn function_and_editing_keys() {
        let none = Modifiers::default();
        let mode = TermMode::NONE;
        assert_eq!(send(&key("f1", None, none), mode), Some(b"\x1bOP".to_vec()));
        assert_eq!(
            send(&key("f5", None, none), mode),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            send(&key("f12", None, ctrl()), mode),
            Some(b"\x1b[24;5~".to_vec())
        );
        assert_eq!(
            send(&key("delete", None, none), mode),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(send(&key("enter", None, none), mode), Some(b"\r".to_vec()));
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            send(&key("tab", None, shift), mode),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[::core::prelude::v1::test]
    fn text_and_meta() {
        let mode = TermMode::NONE;
        assert_eq!(
            send(&key("a", Some("a"), Modifiers::default()), mode),
            Some(b"a".to_vec())
        );
        assert_eq!(
            send(&key("b", Some("∫"), alt()), mode),
            Some(b"\x1bb".to_vec())
        );
        // macOS: Option types its character.
        assert_eq!(
            to_esc(&key("s", Some("ß"), alt()), mode, false).map(Cow::into_owned),
            Some("ß".as_bytes().to_vec())
        );
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(send(&key("c", Some("c"), cmd), mode), None);
    }
}
