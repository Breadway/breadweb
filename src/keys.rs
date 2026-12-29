//! Slint's keys, in the words CEF uses.

use slint::platform::Key;

pub const SHIFT: u32 = 1 << 1;
pub const CONTROL: u32 = 1 << 2;
pub const ALT: u32 = 1 << 3;
pub const LEFT_BUTTON: u32 = 1 << 4;
pub const MIDDLE_BUTTON: u32 = 1 << 5;
pub const RIGHT_BUTTON: u32 = 1 << 6;

pub struct Pressed {
    /// The Windows key code, which is what pages see as `keyCode`.
    pub code: i32,
    /// What it types, or 0.
    pub types: u16,
}

pub fn pressed(text: &str) -> Option<Pressed> {
    let c = text.chars().next()?;
    let special = [
        (Key::Backspace, 0x08, 0x08),
        (Key::Tab, 0x09, 0x09),
        (Key::Backtab, 0x09, 0x09),
        (Key::Return, 0x0d, 0x0d),
        (Key::Shift, 0x10, 0),
        (Key::ShiftR, 0x10, 0),
        (Key::Control, 0x11, 0),
        (Key::ControlR, 0x11, 0),
        (Key::Alt, 0x12, 0),
        (Key::AltGr, 0x12, 0),
        (Key::Escape, 0x1b, 0),
        (Key::Space, 0x20, 0x20),
        (Key::PageUp, 0x21, 0),
        (Key::PageDown, 0x22, 0),
        (Key::End, 0x23, 0),
        (Key::Home, 0x24, 0),
        (Key::LeftArrow, 0x25, 0),
        (Key::UpArrow, 0x26, 0),
        (Key::RightArrow, 0x27, 0),
        (Key::DownArrow, 0x28, 0),
        (Key::Insert, 0x2d, 0),
        (Key::Delete, 0x2e, 0),
        (Key::F1, 0x70, 0),
        (Key::F2, 0x71, 0),
        (Key::F3, 0x72, 0),
        (Key::F4, 0x73, 0),
        (Key::F5, 0x74, 0),
        (Key::F6, 0x75, 0),
        (Key::F7, 0x76, 0),
        (Key::F8, 0x77, 0),
        (Key::F9, 0x78, 0),
        (Key::F10, 0x79, 0),
        (Key::F11, 0x7a, 0),
        (Key::F12, 0x7b, 0),
    ];
    if let Some((_, code, types)) = special.iter().find(|(key, ..)| char::from(*key) == c) {
        return Some(Pressed {
            code: *code,
            types: *types,
        });
    }
    // Slint keeps its other special keys in the private use area.
    if ('\u{e000}'..='\u{f8ff}').contains(&c) {
        return None;
    }
    let code = match c {
        'a'..='z' | 'A'..='Z' | '0'..='9' => c.to_ascii_uppercase() as i32,
        ')' => 0x30,
        '!' => 0x31,
        '@' => 0x32,
        '#' => 0x33,
        '$' => 0x34,
        '%' => 0x35,
        '^' => 0x36,
        '&' => 0x37,
        '*' => 0x38,
        '(' => 0x39,
        ';' | ':' => 0xba,
        '=' | '+' => 0xbb,
        ',' | '<' => 0xbc,
        '-' | '_' => 0xbd,
        '.' | '>' => 0xbe,
        '/' | '?' => 0xbf,
        '`' | '~' => 0xc0,
        '[' | '{' => 0xdb,
        '\\' | '|' => 0xdc,
        ']' | '}' => 0xdd,
        '\'' | '"' => 0xde,
        _ => 0,
    };
    let mut units = [0; 2];
    let types = match c.encode_utf16(&mut units) {
        [unit] => *unit,
        _ => 0,
    };
    Some(Pressed { code, types })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_symbols_type_themselves() {
        for (text, code) in [("a", 0x41), ("A", 0x41), ("?", 0xbf), ("é", 0)] {
            let key = pressed(text).unwrap();
            assert_eq!(key.code, code);
            assert_eq!(key.types, text.encode_utf16().next().unwrap());
        }
    }

    #[test]
    fn arrows_type_nothing() {
        let key = pressed(&char::from(Key::LeftArrow).to_string()).unwrap();
        assert_eq!((key.code, key.types), (0x25, 0));
    }

    #[test]
    fn return_types_a_carriage_return() {
        let key = pressed(&char::from(Key::Return).to_string()).unwrap();
        assert_eq!((key.code, key.types), (0x0d, 0x0d));
    }
}
