//! The desktop's colours: Knead's inside Knead, and bread-theme's elsewhere.

use std::{
    cell::Cell,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde_json::Value;
use slint::{Color, ComponentHandle};

use crate::{MainWindow, Theme};

#[derive(Debug, PartialEq)]
struct Colours {
    bg: Color,
    fg: Color,
    accent: Color,
    on: Color,
    day: bool,
}

fn hex(text: &str) -> Option<Color> {
    let n = u32::from_str_radix(text.get(..6)?, 16).ok()?;
    Some(Color::from_rgb_u8((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// Knead's `look.json`, where colours look like `rgba(0b1114ff)`.
fn from_knead(text: &str) -> Option<Colours> {
    let look: serde_json::Value = serde_json::from_str(text).ok()?;
    let colour = |name: &str| hex(look[name].as_str()?.strip_prefix("rgba(")?);
    let bg = colour("panel_colour")?;
    Some(Colours {
        bg,
        fg: colour("text_colour")?,
        accent: colour("active_border")?,
        on: bg,
        day: look["day"].as_bool().unwrap_or(false),
    })
}

/// bread-theme's stylesheet, with lines like `@define-color bg #0c0c0c;`.
fn from_bread(text: &str) -> Option<Colours> {
    let colour = |name: &str| {
        let start = format!("@define-color {name} #");
        hex(text.lines().find_map(|l| l.trim().strip_prefix(&start))?)
    };
    Some(Colours {
        bg: colour("bg")?,
        fg: colour("fg")?,
        accent: colour("accent")?,
        on: colour("on-accent")?,
        day: false,
    })
}

/// How long a spring takes to settle, in milliseconds, and whether it goes
/// noticeably too far.
fn motion(settings: &Value) -> Option<(i64, bool)> {
    let spring = &settings["spring"];
    if spring["instant"] == true {
        return Some((0, false));
    }
    let stiffness = spring["stiffness"].as_f64()?.max(1.0);
    let half = spring["damping"].as_f64()?.max(0.1) / 2.0;
    let slowest = half - (half * half - stiffness).max(0.0).sqrt();
    let bouncy = half / stiffness.sqrt() < 0.6;
    Some(((4000.0 / slowest).clamp(80.0, 600.0) as i64, bouncy))
}

/// Move the way Knead does, now and whenever its settings change.
pub fn follow_motion(window: &MainWindow) {
    let Some(socket) = std::env::var_os("KNEAD_SOCKET") else {
        return;
    };
    let weak = window.as_weak();
    std::thread::spawn(move || {
        let ask = |request: &str| {
            let mut knead = UnixStream::connect(Path::new(&socket))?;
            writeln!(knead, r#"{{"request":"{request}"}}"#)?;
            Ok::<_, std::io::Error>(BufReader::new(knead).lines())
        };
        let use_it = |line: &str| {
            let message: Value = serde_json::from_str(line).unwrap_or_default();
            if let Some((time, bouncy)) = motion(&message["data"]) {
                let _ = weak.upgrade_in_event_loop(move |window| {
                    let theme = window.global::<Theme>();
                    theme.set_motion(time);
                    theme.set_bouncy(bouncy);
                });
            }
        };
        // Listen first, so that no change is missed.
        let events = ask("subscribe");
        if let Ok(Some(Ok(line))) = ask("settings").map(|mut lines| lines.next()) {
            use_it(&line);
        }
        for line in events.into_iter().flatten().map_while(Result::ok) {
            if line.starts_with(r#"{"event":"settings""#) {
                use_it(&line);
            }
        }
    });
}

pub struct Watch {
    knead: bool,
    file: PathBuf,
    seen: Cell<Option<SystemTime>>,
}

impl Watch {
    pub fn new() -> Self {
        let folder = |name| std::env::var_os(name).map(PathBuf::from);
        let knead = std::env::var_os("KNEAD_SOCKET").is_some();
        let file = if knead {
            folder("XDG_CONFIG_HOME")
                .or_else(|| Some(folder("HOME")?.join(".config")))
                .unwrap_or_default()
                .join("knead/look.json")
        } else {
            folder("XDG_RUNTIME_DIR")
                .unwrap_or_default()
                .join("bread/theme.css")
        };
        Self {
            knead,
            file,
            seen: Cell::default(),
        }
    }

    /// Use the colours if they have changed. Without a file, or while it is
    /// being written, the ones from before stay.
    pub fn apply(&self, window: &MainWindow) {
        let changed = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok();
        if changed.is_none() || changed == self.seen.get() {
            return;
        }
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        let colours = if self.knead {
            from_knead(&text)
        } else {
            from_bread(&text)
        };
        let Some(colours) = colours else { return };
        self.seen.set(changed);
        let theme = window.global::<Theme>();
        theme.set_bg(colours.bg);
        theme.set_fg(colours.fg);
        theme.set_accent(colours.accent);
        theme.set_on(colours.on);
        theme.set_day(colours.day);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_kinds_of_file_are_understood() {
        let knead = r#"{"active_border": "rgba(6ab8e7ff)", "panel_colour": "rgba(0b1114ff)",
            "text_colour": "rgba(e9eff2ff)", "day": true}"#;
        let colours = from_knead(knead).unwrap();
        assert_eq!(colours.accent, Color::from_rgb_u8(0x6a, 0xb8, 0xe7));
        assert!(colours.day);
        let bread = "@define-color bg #0c0c0c;\n@define-color fg #e8e8e8;\n\
            @define-color accent #3399a4;\n@define-color on-accent #11111b;";
        let colours = from_bread(bread).unwrap();
        assert_eq!(colours.accent, Color::from_rgb_u8(0x33, 0x99, 0xa4));
        assert_eq!(colours.on, Color::from_rgb_u8(0x11, 0x11, 0x1b));
    }

    #[test]
    fn motion_takes_as_long_as_the_spring() {
        let time = |stiffness: f64, damping: f64, instant: bool| {
            motion(&serde_json::json!({
                "spring": { "stiffness": stiffness, "damping": damping, "instant": instant }
            }))
        };
        assert_eq!(time(420.0, 32.0, false), Some((250, false)));
        assert_eq!(time(380.0, 18.0, false), Some((444, true)));
        assert_eq!(time(420.0, 32.0, true), Some((0, false)));
        assert_eq!(motion(&Value::Null), None);
    }

    #[test]
    fn half_a_file_is_not_used() {
        assert_eq!(from_knead(r#"{"panel_colour": "rgba(0b"#), None);
        assert_eq!(from_knead("{}"), None);
        assert_eq!(from_bread("@define-color bg #0c0c0c;"), None);
    }
}
