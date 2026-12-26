//! The desktop's clipboard, for pages. On Wayland CEF draws pages without a
//! window of its own and then never reaches the system clipboard (#4341).

use std::{
    io::Write,
    process::{Command, Stdio},
};

/// What another program put there. Empty or missing is nothing to paste.
pub fn read() -> Option<String> {
    let out = Command::new("timeout")
        .args(["1", "wl-paste", "--no-newline"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    (!text.is_empty()).then_some(text)
}

/// Put text there for every program, and let it go when another takes over.
/// Falls back to the window's own clipboard if wl-copy is not there.
pub fn write(text: &str, window: Option<&crate::MainWindow>) -> bool {
    let started = Command::new("wl-copy")
        .args(["--type", "text/plain;charset=utf-8"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = started {
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(text.as_bytes());
        }
        // It forks into the background, and exits when it has the text.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return true;
    }
    if let Some(window) = window {
        window.invoke_copy_text(text.to_owned().into());
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_paste_is_none() {
        // Without a Wayland display there is no clipboard to ask.
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            assert_eq!(read(), None);
        }
    }
}
