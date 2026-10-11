//! Turns GPUI keystrokes into `Input.dispatchKeyEvent` parameters.

use gpui_kit::{Keystroke, Modifiers};
use serde_json::{Value, json};

/// CDP's modifier bits: Alt 1, Ctrl 2, Meta 4, Shift 8.
pub fn modifier_bits(m: &Modifiers) -> u8 {
    u8::from(m.alt) | u8::from(m.control) << 1 | u8::from(m.platform) << 2 | u8::from(m.shift) << 3
}

/// A key's DOM `key` and `code`, and its Windows virtual key code.
fn named(key: &str) -> Option<(&'static str, &'static str, u32)> {
    Some(match key {
        "enter" => ("Enter", "Enter", 13),
        "tab" => ("Tab", "Tab", 9),
        "backspace" => ("Backspace", "Backspace", 8),
        "escape" => ("Escape", "Escape", 27),
        "delete" => ("Delete", "Delete", 46),
        "insert" => ("Insert", "Insert", 45),
        "home" => ("Home", "Home", 36),
        "end" => ("End", "End", 35),
        "pageup" => ("PageUp", "PageUp", 33),
        "pagedown" => ("PageDown", "PageDown", 34),
        "left" => ("ArrowLeft", "ArrowLeft", 37),
        "up" => ("ArrowUp", "ArrowUp", 38),
        "right" => ("ArrowRight", "ArrowRight", 39),
        "down" => ("ArrowDown", "ArrowDown", 40),
        "space" => (" ", "Space", 32),
        "-" => ("-", "Minus", 189),
        "=" => ("=", "Equal", 187),
        "[" => ("[", "BracketLeft", 219),
        "]" => ("]", "BracketRight", 221),
        "\\" => ("\\", "Backslash", 220),
        ";" => (";", "Semicolon", 186),
        "'" => ("'", "Quote", 222),
        "," => (",", "Comma", 188),
        "." => (".", "Period", 190),
        "/" => ("/", "Slash", 191),
        "`" => ("`", "Backquote", 192),
        _ => return None,
    })
}

/// The editing command macOS would run for a Cmd shortcut; headless
/// browsers don't map those keys themselves.
fn mac_command(keystroke: &Keystroke) -> Option<&'static str> {
    let m = &keystroke.modifiers;
    if !cfg!(target_os = "macos") || !m.platform || m.control || m.alt {
        return None;
    }
    Some(match (keystroke.key.as_str(), m.shift) {
        ("a", false) => "selectAll",
        ("z", false) => "undo",
        ("z", true) => "redo",
        _ => return None,
    })
}

/// The `Input.dispatchKeyEvent` parameters for pressing (`down`) or
/// releasing `keystroke`; `None` for keys the page shouldn't get.
pub fn key_event(keystroke: &Keystroke, down: bool, repeat: bool) -> Option<Value> {
    let k = keystroke.key.as_str();
    let m = &keystroke.modifiers;
    let (key, code, key_code) = if let Some((key, code, vk)) = named(k) {
        (key.to_string(), code.to_string(), vk)
    } else if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        (format!("F{n}"), format!("F{n}"), 111 + n)
    } else if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() {
        let c = k.as_bytes()[0] as char;
        let key = keystroke.key_char.clone().unwrap_or_else(|| {
            if m.shift {
                c.to_ascii_uppercase().to_string()
            } else {
                c.to_string()
            }
        });
        let code = if c.is_ascii_digit() {
            format!("Digit{c}")
        } else {
            format!("Key{}", c.to_ascii_uppercase())
        };
        (key, code, c.to_ascii_uppercase() as u32)
    } else {
        // Other layouts' characters: the typed character is all we know.
        let key = keystroke.key_char.clone().unwrap_or_else(|| k.to_string());
        if key.chars().count() != 1 {
            return None;
        }
        (key, String::new(), 0)
    };
    let mut event = json!({
        "type": "keyUp",
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": key_code,
        "nativeVirtualKeyCode": key_code,
        "modifiers": modifier_bits(m),
    });
    if !down {
        return Some(event);
    }
    // Shortcuts with Ctrl or Cmd type nothing; Alt may (AltGr, macOS Option).
    let text = if m.control || m.platform {
        None
    } else if k == "enter" {
        Some("\r".to_string())
    } else if k == "space" {
        Some(" ".to_string())
    } else {
        keystroke
            .key_char
            .clone()
            .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
    };
    match text {
        Some(text) => {
            event["type"] = json!("keyDown");
            event["text"] = json!(text);
            event["unmodifiedText"] = json!(text);
        }
        None => event["type"] = json!("rawKeyDown"),
    }
    if repeat {
        event["autoRepeat"] = json!(true);
    }
    if let Some(command) = mac_command(keystroke) {
        event["commands"] = json!([command]);
    }
    Some(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(s: &str) -> Keystroke {
        Keystroke::parse(s).unwrap()
    }

    #[::core::prelude::v1::test]
    fn letters_type_their_character() {
        let mut a = stroke("a");
        a.key_char = Some("a".into());
        let down = key_event(&a, true, false).unwrap();
        assert_eq!(down["type"], "keyDown");
        assert_eq!(down["key"], "a");
        assert_eq!(down["code"], "KeyA");
        assert_eq!(down["windowsVirtualKeyCode"], 65);
        assert_eq!(down["text"], "a");
        let up = key_event(&a, false, false).unwrap();
        assert_eq!(up["type"], "keyUp");
        assert!(up.get("text").is_none());

        let mut shifted = stroke("shift-a");
        shifted.key_char = Some("A".into());
        let down = key_event(&shifted, true, false).unwrap();
        assert_eq!(down["key"], "A");
        assert_eq!(down["modifiers"], 8);
    }

    #[::core::prelude::v1::test]
    fn named_keys_and_shortcuts_type_nothing() {
        let left = key_event(&stroke("left"), true, false).unwrap();
        assert_eq!(left["type"], "rawKeyDown");
        assert_eq!(left["key"], "ArrowLeft");
        let enter = key_event(&stroke("enter"), true, false).unwrap();
        assert_eq!(enter["text"], "\r");
        let mut ctrl_a = stroke("ctrl-a");
        ctrl_a.key_char = Some("a".into());
        let down = key_event(&ctrl_a, true, false).unwrap();
        assert_eq!(down["type"], "rawKeyDown");
        assert_eq!(down["modifiers"], 2);
        let f5 = key_event(&stroke("f5"), true, true).unwrap();
        assert_eq!(f5["key"], "F5");
        assert_eq!(f5["windowsVirtualKeyCode"], 116);
        assert_eq!(f5["autoRepeat"], true);
    }

    #[::core::prelude::v1::test]
    fn modifier_bits_follow_cdp() {
        let m = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(modifier_bits(&m), 9);
    }
}
