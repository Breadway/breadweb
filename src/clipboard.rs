//! The desktop's clipboard, for pages. On Wayland CEF draws pages without a
//! window of its own and then never reaches the system clipboard (#4341).

use std::{
    io::Write,
    process::{Command, Stdio},
};

/// What another program put there.
pub enum Clip {
    Text(String),
    Image { bytes: Vec<u8>, mime: &'static str },
}

const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];
const IMAGE_TYPES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/bmp",
];
/// Nothing bigger is pasted, so a huge file cannot stall the window.
const MOST: usize = 32 * 1024 * 1024;

fn wl(args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("timeout")
        .arg("2")
        .arg("wl-paste")
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// Whether the clipboard offers text right now, without reading its contents.
pub fn has_text() -> bool {
    let Some(types) = wl(&["--list-types"]) else {
        return false;
    };
    let types = String::from_utf8_lossy(&types);
    types
        .lines()
        .map(str::trim)
        .any(|kind| TEXT_TYPES.contains(&kind))
}

/// What the clipboard holds, if it is text or a picture.
pub fn read() -> Option<Clip> {
    let types = wl(&["--list-types"])?;
    let types = String::from_utf8_lossy(&types);
    let offered: Vec<&str> = types.lines().map(str::trim).collect();
    for wanted in TEXT_TYPES {
        if offered.contains(&wanted)
            && let Some(bytes) = wl(&["--no-newline", "--type", wanted])
            && !bytes.is_empty()
            && let Ok(text) = String::from_utf8(bytes)
        {
            return Some(Clip::Text(text));
        }
    }
    for wanted in IMAGE_TYPES {
        if offered.contains(&wanted)
            && let Some(bytes) = wl(&["--no-newline", "--type", wanted])
            && !bytes.is_empty()
            && bytes.len() <= MOST
        {
            return Some(Clip::Image {
                bytes,
                mime: wanted,
            });
        }
    }
    // A few compositors do not list types.
    let bytes = wl(&["--no-newline"])?;
    (!bytes.is_empty())
        .then(|| String::from_utf8(bytes).ok())
        .flatten()
        .map(Clip::Text)
}

fn put(bytes: &[u8], mime: &str) -> bool {
    let started = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = started {
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(bytes);
        }
        // It forks into the background, and exits when it has the text.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return true;
    }
    false
}

/// Put text there for every program, and let it go when another takes over.
/// Falls back to the window's own clipboard if wl-copy is not there.
pub fn write(text: &str, window: Option<&crate::MainWindow>) -> bool {
    if put(text.as_bytes(), "text/plain;charset=utf-8") {
        return true;
    }
    if let Some(window) = window {
        window.invoke_copy_text(text.to_owned().into());
        return true;
    }
    false
}

/// Put a picture there, such as one a page's copy button made.
pub fn write_image(bytes: &[u8], mime: &str) -> bool {
    if !mime.starts_with("image/") {
        return false;
    }
    put(bytes, mime)
}
