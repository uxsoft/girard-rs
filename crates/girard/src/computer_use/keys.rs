//! The keys `press_keys` names, and their X keysyms for the Wayland portal.

/// A modifier held while a key is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Shift,
    Alt,
    /// Command on macOS, the Windows or Super key elsewhere.
    Meta,
}

impl Modifier {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Modifier::Ctrl,
            "shift" => Modifier::Shift,
            "alt" | "option" | "opt" => Modifier::Alt,
            "meta" | "cmd" | "command" | "super" | "win" | "windows" => Modifier::Meta,
            _ => return None,
        })
    }

    pub fn keysym(self) -> u32 {
        match self {
            Modifier::Ctrl => 0xffe3,
            Modifier::Shift => 0xffe1,
            Modifier::Alt => 0xffe9,
            Modifier::Meta => 0xffeb,
        }
    }
}

/// A key that isn't a modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A character key, lowercase for letters.
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1 to F12.
    F(u8),
}

impl Key {
    pub fn parse(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        Some(match lower.as_str() {
            "enter" | "return" => Key::Enter,
            "tab" => Key::Tab,
            "escape" | "esc" => Key::Escape,
            "backspace" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "space" => Key::Space,
            "up" | "arrowup" => Key::Up,
            "down" | "arrowdown" => Key::Down,
            "left" | "arrowleft" => Key::Left,
            "right" | "arrowright" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "pgup" => Key::PageUp,
            "pagedown" | "pgdn" => Key::PageDown,
            "plus" => Key::Char('+'),
            "minus" => Key::Char('-'),
            _ => {
                if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
                    return (1..=12).contains(&n).then_some(Key::F(n));
                }
                let mut chars = name.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if !c.is_control() && !c.is_whitespace() => {
                        Key::Char(c.to_ascii_lowercase())
                    }
                    _ => return None,
                }
            }
        })
    }

    pub fn keysym(self) -> u32 {
        match self {
            Key::Char(c) => char_keysym(c),
            Key::Enter => 0xff0d,
            Key::Tab => 0xff09,
            Key::Escape => 0xff1b,
            Key::Backspace => 0xff08,
            Key::Delete => 0xffff,
            Key::Space => 0x20,
            Key::Up => 0xff52,
            Key::Down => 0xff54,
            Key::Left => 0xff51,
            Key::Right => 0xff53,
            Key::Home => 0xff50,
            Key::End => 0xff57,
            Key::PageUp => 0xff55,
            Key::PageDown => 0xff56,
            Key::F(n) => 0xffbe + u32::from(n) - 1,
        }
    }
}

/// The X keysym that types `c`: Latin-1 characters are their own code,
/// others the Unicode range.
pub fn char_keysym(c: char) -> u32 {
    match c {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        c => 0x0100_0000 + c as u32,
    }
}

/// A key with the modifiers held while it is pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    pub modifiers: Vec<Modifier>,
    pub key: Key,
}

/// Parses `"ctrl+shift+t"`, `"enter"` or `"cmd+space"`.
pub fn parse_combo(keys: &str) -> Result<Combo, String> {
    let parts: Vec<&str> = keys.split('+').map(str::trim).collect();
    // A trailing "+" names the plus key itself, as in "ctrl++".
    let (parts, plus) = match parts.as_slice() {
        [rest @ .., "", ""] if !rest.is_empty() => (rest.to_vec(), true),
        _ => (parts, false),
    };
    let (key_name, modifier_names) = if plus {
        (None, &parts[..])
    } else {
        match parts.split_last() {
            Some((key, modifiers)) => (Some(*key), modifiers),
            None => return Err("Name a key, such as \"enter\" or \"ctrl+s\".".into()),
        }
    };
    let mut modifiers = Vec::new();
    for name in modifier_names {
        let modifier = Modifier::parse(name)
            .ok_or_else(|| format!("\"{name}\" isn't a modifier: use ctrl, shift, alt or meta."))?;
        if !modifiers.contains(&modifier) {
            modifiers.push(modifier);
        }
    }
    let key = match key_name {
        None => Key::Char('+'),
        Some(name) => match Key::parse(name) {
            Some(key) => key,
            None if Modifier::parse(name).is_some() => {
                return Err("Press a modifier with a key, such as \"meta+space\".".into());
            }
            None => return Err(format!("Unknown key \"{name}\".")),
        },
    };
    Ok(Combo { modifiers, key })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combos() {
        assert_eq!(
            parse_combo("ctrl+shift+T").unwrap(),
            Combo {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: Key::Char('t'),
            }
        );
        assert_eq!(parse_combo("Enter").unwrap().key, Key::Enter);
        assert_eq!(
            parse_combo("cmd + space").unwrap().modifiers,
            vec![Modifier::Meta]
        );
        assert_eq!(parse_combo("f5").unwrap().key, Key::F(5));
        assert_eq!(parse_combo("ctrl++").unwrap().key, Key::Char('+'));
        assert_eq!(parse_combo("ctrl+plus").unwrap().key, Key::Char('+'));
        assert!(parse_combo("f13").is_err());
        assert!(parse_combo("hyper+a").is_err());
        assert!(parse_combo("").is_err());
        assert!(parse_combo("meta").is_err());
        assert!(parse_combo("ctrl+nope").is_err());
    }

    #[test]
    fn keysyms() {
        assert_eq!(Key::Char('a').keysym(), 0x61);
        assert_eq!(Key::Enter.keysym(), 0xff0d);
        assert_eq!(Key::F(1).keysym(), 0xffbe);
        assert_eq!(Key::F(12).keysym(), 0xffc9);
        assert_eq!(char_keysym('é'), 0xe9);
        assert_eq!(char_keysym('€'), 0x0100_20ac);
        assert_eq!(char_keysym('\n'), 0xff0d);
    }
}
