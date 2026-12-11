//! Keystrokes shown while recording (the Mac repo's
//! docs/recording-tools.md, part 2): a key pressed, with the modifiers
//! held, as the pill shows it ("Ctrl C", "Ctrl Shift S", "Win E"). With
//! Only shortcuts (the default), plain typing isn't shown at all; with All
//! keys, characters are sent as typed text, which the pill groups into
//! words. Nothing here is logged or stored.

use serde::Serialize;

use super::KeystrokeMode;

/// The modifiers held when a key went down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Windows key, Super on Linux.
    pub meta: bool,
}

/// A key, as the platform's hook reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A letter, digit or other character the key types without Shift
    /// (lowercase for letters).
    Char(char),
    /// A named key: Enter, Tab, F5, arrows...
    Named(&'static str),
    /// A modifier on its own: shown only while held with others.
    Modifier,
}

/// What the effects window gets for one key press.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyLabel {
    /// "Ctrl C", or for typed text the character ("a", "A", " ").
    pub text: String,
    /// Typed text (All keys, no Ctrl, Alt or Windows key): grouped into
    /// words by the pill.
    pub typed: bool,
}

/// The label for a key press, or none when it isn't shown in `mode`.
pub fn label(modifiers: Modifiers, key: Key, mode: KeystrokeMode) -> Option<KeyLabel> {
    let command = modifiers.ctrl || modifiers.alt || modifiers.meta;
    match key {
        Key::Modifier => None,
        Key::Char(character) if !command => {
            if mode == KeystrokeMode::Shortcuts {
                return None;
            }
            let typed = if modifiers.shift { character.to_uppercase().next().unwrap_or(character) } else { character };
            Some(KeyLabel { text: typed.to_string(), typed: true })
        }
        Key::Named(name) if !command && mode == KeystrokeMode::Shortcuts && !is_function_key(name) => None,
        Key::Named(name) if !command && mode == KeystrokeMode::All && name == "Space" => Some(KeyLabel { text: " ".into(), typed: true }),
        _ => {
            let mut parts: Vec<String> = Vec::new();
            if modifiers.meta {
                parts.push(if cfg!(windows) { "Win".into() } else { "Super".into() });
            }
            if modifiers.ctrl {
                parts.push("Ctrl".into());
            }
            if modifiers.alt {
                parts.push("Alt".into());
            }
            if modifiers.shift {
                parts.push("Shift".into());
            }
            parts.push(match key {
                Key::Char(character) => character.to_uppercase().collect(),
                Key::Named(name) => name.to_string(),
                Key::Modifier => unreachable!(),
            });
            Some(KeyLabel { text: parts.join(" "), typed: false })
        }
    }
}

/// F1 to F24: shown in Only shortcuts too.
fn is_function_key(name: &str) -> bool {
    name.strip_prefix('F').is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
}

/// A Windows virtual-key code as a key; none for keys not shown (mouse
/// buttons, IME keys...).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_key(vk: u32) -> Option<Key> {
    Some(match vk {
        0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5 | 0x14 => Key::Modifier,
        0x30..=0x39 | 0x41..=0x5A => Key::Char(char::from_u32(vk)?.to_ascii_lowercase()),
        0x60..=0x69 => Key::Char(char::from_u32(vk - 0x60 + u32::from(b'0'))?),
        0x70..=0x87 => Key::Named(FUNCTION_KEYS[(vk - 0x70) as usize]),
        0x08 => Key::Named("Backspace"),
        0x09 => Key::Named("Tab"),
        0x0D => Key::Named("Enter"),
        0x1B => Key::Named("Esc"),
        0x20 => Key::Named("Space"),
        0x21 => Key::Named("PgUp"),
        0x22 => Key::Named("PgDn"),
        0x23 => Key::Named("End"),
        0x24 => Key::Named("Home"),
        0x25 => Key::Named("←"),
        0x26 => Key::Named("↑"),
        0x27 => Key::Named("→"),
        0x28 => Key::Named("↓"),
        0x2C => Key::Named("PrtSc"),
        0x2D => Key::Named("Ins"),
        0x2E => Key::Named("Del"),
        0x6A => Key::Char('*'),
        0x6B => Key::Char('+'),
        0x6D => Key::Char('-'),
        0x6E => Key::Char('.'),
        0x6F => Key::Char('/'),
        0xBA => Key::Char(';'),
        0xBB => Key::Char('='),
        0xBC => Key::Char(','),
        0xBD => Key::Char('-'),
        0xBE => Key::Char('.'),
        0xBF => Key::Char('/'),
        0xC0 => Key::Char('`'),
        0xDB => Key::Char('['),
        0xDC => Key::Char('\\'),
        0xDD => Key::Char(']'),
        0xDE => Key::Char('\''),
        _ => return None,
    })
}

/// An X11 keysym as a key.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn x11_key(keysym: u32) -> Option<Key> {
    Some(match keysym {
        0xffe1..=0xffee | 0xfe03 => Key::Modifier,
        0x20 => Key::Named("Space"),
        0x21..=0x7e => Key::Char(char::from_u32(keysym)?.to_ascii_lowercase()),
        0xffbe..=0xffd5 => Key::Named(FUNCTION_KEYS[(keysym - 0xffbe) as usize]),
        0xff08 => Key::Named("Backspace"),
        0xff09 | 0xfe20 => Key::Named("Tab"),
        0xff0d | 0xff8d => Key::Named("Enter"),
        0xff1b => Key::Named("Esc"),
        0xff50 => Key::Named("Home"),
        0xff51 => Key::Named("←"),
        0xff52 => Key::Named("↑"),
        0xff53 => Key::Named("→"),
        0xff54 => Key::Named("↓"),
        0xff55 => Key::Named("PgUp"),
        0xff56 => Key::Named("PgDn"),
        0xff57 => Key::Named("End"),
        0xff61 => Key::Named("PrtSc"),
        0xff63 => Key::Named("Ins"),
        0xffff => Key::Named("Del"),
        0xffb0..=0xffb9 => Key::Char(char::from_u32(keysym - 0xffb0 + u32::from(b'0'))?),
        _ => return None,
    })
}

const FUNCTION_KEYS: [&str; 24] =
    ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24"];

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers { ctrl: false, alt: false, shift: false, meta: false };
    const CTRL: Modifiers = Modifiers { ctrl: true, alt: false, shift: false, meta: false };

    fn text(modifiers: Modifiers, key: Key, mode: KeystrokeMode) -> Option<String> {
        label(modifiers, key, mode).map(|label| label.text)
    }

    #[test]
    fn only_shortcuts_hides_typing() {
        let mode = KeystrokeMode::Shortcuts;
        assert_eq!(text(CTRL, Key::Char('c'), mode).as_deref(), Some("Ctrl C"));
        assert_eq!(text(Modifiers { shift: true, ..CTRL }, Key::Char('s'), mode).as_deref(), Some("Ctrl Shift S"));
        assert_eq!(text(Modifiers { alt: true, ..NONE }, Key::Named("Tab"), mode).as_deref(), Some("Alt Tab"));
        assert_eq!(text(NONE, Key::Char('a'), mode), None);
        assert_eq!(text(Modifiers { shift: true, ..NONE }, Key::Char('a'), mode), None);
        assert_eq!(text(NONE, Key::Named("Enter"), mode), None);
        // Function keys are shortcuts on their own.
        assert_eq!(text(NONE, Key::Named("F5"), mode).as_deref(), Some("F5"));
        assert_eq!(text(CTRL, Key::Modifier, mode), None);
    }

    #[test]
    fn all_keys_sends_typed_text() {
        let mode = KeystrokeMode::All;
        assert_eq!(label(NONE, Key::Char('a'), mode), Some(KeyLabel { text: "a".into(), typed: true }));
        assert_eq!(label(Modifiers { shift: true, ..NONE }, Key::Char('a'), mode), Some(KeyLabel { text: "A".into(), typed: true }));
        assert_eq!(label(NONE, Key::Named("Space"), mode), Some(KeyLabel { text: " ".into(), typed: true }));
        assert_eq!(label(NONE, Key::Named("Enter"), mode), Some(KeyLabel { text: "Enter".into(), typed: false }));
        assert_eq!(label(CTRL, Key::Char('v'), mode), Some(KeyLabel { text: "Ctrl V".into(), typed: false }));
    }

    #[test]
    fn platform_keys() {
        assert_eq!(windows_key(0x43), Some(Key::Char('c')));
        assert_eq!(windows_key(0x74), Some(Key::Named("F5")));
        assert_eq!(windows_key(0xA2), Some(Key::Modifier));
        assert_eq!(windows_key(0x25), Some(Key::Named("←")));
        assert_eq!(windows_key(0x01), None);
        assert_eq!(x11_key(0x63), Some(Key::Char('c')));
        assert_eq!(x11_key(0x43), Some(Key::Char('c')));
        assert_eq!(x11_key(0xffc2), Some(Key::Named("F5")));
        assert_eq!(x11_key(0xffe3), Some(Key::Modifier));
        assert_eq!(x11_key(0xff0d), Some(Key::Named("Enter")));
    }
}
