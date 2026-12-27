//! Files that pages save: where they go, and how far they are.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Save {
    pub path: PathBuf,
    pub url: String,
    pub received: i64,
    /// 0 if the server did not say.
    pub total: i64,
    pub how: How,
    pub paused: bool,
}

impl Save {
    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    pub fn progress(&self) -> f32 {
        if self.total > 0 {
            (self.received as f32 / self.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn note(&self) -> String {
        match self.how {
            How::Done => format!("{} saved", size(self.received)),
            How::Failed => "Not saved".into(),
            How::Running if self.paused => {
                format!("Paused at {}", size(self.received))
            }
            How::Running if self.total > 0 => {
                format!("{} of {}", size(self.received), size(self.total))
            }
            How::Running => size(self.received),
        }
    }
}

pub fn size(bytes: i64) -> String {
    let mut size = bytes.max(0) as f64;
    for unit in ["B", "kB", "MB"] {
        if size < 1000.0 {
            let digits = usize::from(unit != "B" && size < 10.0);
            return format!("{size:.digits$} {unit}");
        }
        size /= 1000.0;
    }
    format!("{size:.1} GB")
}

/// The folder that the user chose, if any.
static CHOSEN: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_folder(folder: Option<PathBuf>) {
    if let Ok(mut chosen) = CHOSEN.lock() {
        *chosen = folder;
    }
}

pub fn folder() -> PathBuf {
    if let Some(folder) = CHOSEN.lock().ok().and_then(|c| c.clone()) {
        return folder;
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let told = std::process::Command::new("xdg-user-dir")
        .arg("DOWNLOAD")
        .output();
    let told = told.ok().and_then(|o| String::from_utf8(o.stdout).ok());
    let told = told.map(|t| PathBuf::from(t.trim()));
    // It says the home folder when it does not know.
    told.filter(|t| t.is_absolute() && *t != home)
        .unwrap_or_else(|| home.join("Downloads"))
}

/// A path that nothing has yet. The site chooses the name, so it must not be
/// able to leave the folder or hide the file.
pub fn place(folder: &Path, wanted: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let last = wanted.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.');
    let (stem, end) = match clean.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() && end.len() <= 12 => (stem, format!(".{end}")),
        _ => (clean, String::new()),
    };
    let stem: String = stem.chars().take(50).collect();
    let stem = if stem.is_empty() { "download" } else { &stem };
    let first = folder.join(format!("{stem}{end}"));
    if !taken(&first) {
        return first;
    }
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}){end}")))
        .find(|p| !taken(p))
        .unwrap_or(first)
}

/// Open a file or folder with the user's own program for it.
pub fn show(path: &Path) {
    let started = std::process::Command::new("xdg-open").arg(path).spawn();
    match started {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => eprintln!("breadweb: could not open {}: {error}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_cannot_choose_the_folder() {
        let put = |name| place(Path::new("/d"), name, |_| false);
        assert_eq!(put("a.pdf"), Path::new("/d/a.pdf"));
        for name in ["../../.bashrc", "/etc/bashrc", "..\\bashrc", ".bashrc"] {
            assert_eq!(put(name), Path::new("/d/bashrc"), "{name}");
        }
        assert_eq!(put(".."), Path::new("/d/download"));
        assert_eq!(put("a\n.pdf"), Path::new("/d/a.pdf"));
    }

    #[test]
    fn nothing_is_written_over() {
        let taken = |p: &Path| p.ends_with("a.tar") || p.ends_with("a (1).tar");
        assert_eq!(
            place(Path::new("/d"), "a.tar", taken),
            Path::new("/d/a (2).tar")
        );
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1500), "1.5 kB");
        assert_eq!(size(25_000_000), "25 MB");
        assert_eq!(size(3_200_000_000), "3.2 GB");
    }
}
