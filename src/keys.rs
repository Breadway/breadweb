//! Slint's keys, in the words CEF uses.

use slint::{
    platform::Key,
    winit_030::winit::{
        event::KeyEvent,
        keyboard::{NativeKeyCode, PhysicalKey},
    },
};

use crate::keymap;

pub const SHIFT: u32 = 1 << 1;
pub const CONTROL: u32 = 1 << 2;
pub const ALT: u32 = 1 << 3;
pub const LEFT_BUTTON: u32 = 1 << 4;
pub const MIDDLE_BUTTON: u32 = 1 << 5;
pub const RIGHT_BUTTON: u32 = 1 << 6;

/// The physical identity of a key, independent of the active layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Physical {
    /// The Windows key code for this physical position.
    pub code: i32,
    /// The Linux X11 keycode for this physical position.
    pub native: i32,
}

/// Read the physical key from a winit keyboard event.
pub fn physical(event: &KeyEvent) -> Option<Physical> {
    match &event.physical_key {
        PhysicalKey::Code(code) => {
            let (native, code) = keymap::codes(*code)?;
            Some(Physical { code, native })
        }
        PhysicalKey::Unidentified(NativeKeyCode::Xkb(scancode)) => Some(Physical {
            code: 0,
            native: *scancode as i32 + 8,
        }),
        PhysicalKey::Unidentified(_) => None,
    }
}

pub struct Pressed {
    /// The Windows key code, which is what pages see as `keyCode`.
    pub code: i32,
    /// The Linux native key code, which Chromium uses for `KeyboardEvent.code`.
    pub native: i32,
    /// What it types, or 0.
    pub types: u16,
}

/// Combine the layout-dependent character with the physical key position.
/// The character keeps the layout's Windows key code and text; the physical
/// key supplies the layout-independent native code Chromium uses for DOM code.
pub fn resolve(text: &str, physical: Option<Physical>) -> Option<Pressed> {
    let typed = pressed(text);
    let Some(physical) = physical else {
        return typed;
    };
    if let Some(mut key) = typed {
        key.native = physical.native;
        return (key.code != 0 || key.native != 0).then_some(key);
    }
    (physical.code != 0 || physical.native != 0).then_some(Pressed {
        code: physical.code,
        native: physical.native,
        types: 0,
    })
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
            native: 0,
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
    Some(Pressed {
        code,
        native: 0,
        types,
    })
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
        assert_eq!((key.code, key.native, key.types), (0x0d, 0, 0x0d));
    }

    #[test]
    fn azerty_w_keeps_its_physical_position_and_types_z() {
        let key = resolve(
            "z",
            Some(Physical {
                code: 0x57,
                native: 25,
            }),
        )
        .unwrap();
        assert_eq!((key.code, key.native, key.types), (0x5a, 25, 'z' as u16));
        let us = resolve(
            "w",
            Some(Physical {
                code: 0x57,
                native: 25,
            }),
        )
        .unwrap();
        assert_eq!((us.code, us.native, us.types), (0x57, 25, 'w' as u16));
    }

    #[test]
    fn physical_modifiers_and_function_keys_need_no_text() {
        for (text, code, native) in [
            ("\u{e000}", 0xa0, 50),
            ("\u{e001}", 0xa1, 62),
            ("\u{e002}", 0xa3, 105),
            ("\u{e003}", 0x7b, 96),
            ("", 0x26, 111),
        ] {
            let key = resolve(
                text,
                Some(Physical {
                    code: if native == 111 { 0x26 } else { code },
                    native,
                }),
            )
            .unwrap();
            assert_eq!((key.code, key.native), (code, native));
        }
    }
}
