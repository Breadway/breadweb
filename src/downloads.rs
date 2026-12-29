//! Downloads that finished (and ones still around), kept between runs.

use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::saves::{How, Save, size};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub received: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub time: u64,
}

impl Download {
    pub fn note(&self) -> String {
        if self.failed {
            "Not saved".into()
        } else if self.done {
            format!("{} saved", size(self.received))
        } else if self.paused {
            format!("Paused at {}", size(self.received))
        } else if self.total > 0 {
            format!("{} of {}", size(self.received), size(self.total))
        } else {
            size(self.received)
        }
    }
}

pub struct Downloads {
    file: std::path::PathBuf,
    items: Vec<Download>,
}

impl Downloads {
    const MOST: usize = 300;

    pub fn load(profile: &Path) -> Self {
        let file = profile.join("downloads.json");
        let items = fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<Download>>(&text).ok())
            .unwrap_or_default();
        Self { file, items }
    }

    pub fn items(&self) -> &[Download] {
        &self.items
    }

    pub fn update(&mut self, save: &Save) {
        let path = save.path.to_string_lossy().into_owned();
        let old = self.items.iter().find(|d| d.path == path).cloned();
        let item = Download {
            path,
            name: save.name(),
            url: save.url.clone(),
            received: save.received,
            total: save.total,
            done: save.how == How::Done,
            failed: save.how == How::Failed,
            paused: save.paused,
            time: old.as_ref().map_or_else(
                || {
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                },
                |d| d.time,
            ),
        };
        let save_now = old.as_ref().is_none_or(|d| {
            d.done != item.done
                || d.failed != item.failed
                || d.paused != item.paused
                || d.total != item.total
        });
        if let Some(at) = self.items.iter().position(|d| d.path == item.path) {
            self.items[at] = item;
        } else {
            self.items.insert(0, item);
            self.items.truncate(Self::MOST);
        }
        if save_now {
            self.save();
        }
    }

    pub fn remove(&mut self, path: &str) -> Option<(usize, Download)> {
        let at = self.items.iter().position(|d| d.path == path)?;
        let removed = self.items.remove(at);
        self.save();
        Some((at, removed))
    }

    pub fn restore(&mut self, at: usize, download: Download) {
        if !self.items.iter().any(|d| d.path == download.path) {
            self.items.insert(at.min(self.items.len()), download);
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }

    fn save(&self) {
        let new = self.file.with_extension("new");
        let write = || -> std::io::Result<()> {
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec_pretty(&self.items).unwrap_or_default())?;
            fs::rename(new, &self.file)
        };
        if let Err(error) = write() {
            eprintln!("breadweb: could not save downloads: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn downloads_are_kept_and_updated() {
        let dir = std::env::temp_dir().join(format!("breadweb-dl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut d = Downloads::load(&dir);
        let mut save = Save {
            path: PathBuf::from("/tmp/a.bin"),
            url: "https://a.test/a.bin".into(),
            received: 10,
            total: 100,
            how: How::Running,
            paused: false,
        };
        d.update(&save);
        assert_eq!(d.items().len(), 1);
        assert!(!d.items()[0].done);
        save.how = How::Done;
        save.received = 100;
        d.update(&save);
        let back = Downloads::load(&dir);
        assert!(back.items()[0].done);
        assert_eq!(back.items()[0].note(), "100 B saved");
        d.remove("/tmp/a.bin");
        assert!(Downloads::load(&dir).items().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
