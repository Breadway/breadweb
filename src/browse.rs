//! Browsing history and bookmarks, kept between runs.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::store::{load_json, save_json};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn usable(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

#[cfg(not(test))]
enum HistorySave {
    Write(PathBuf, Vec<Visit>),
    Flush(std::sync::mpsc::Sender<()>),
}

#[cfg(not(test))]
fn history_saver() -> &'static std::sync::mpsc::Sender<HistorySave> {
    use std::sync::{OnceLock, mpsc};
    static SAVER: OnceLock<mpsc::Sender<HistorySave>> = OnceLock::new();
    SAVER.get_or_init(|| {
        let (send, receive) = mpsc::channel::<HistorySave>();
        std::thread::spawn(move || {
            while let Ok(message) = receive.recv() {
                match message {
                    HistorySave::Write(file, visits) => {
                        if let Err(error) = save_json(&file, &visits) {
                            eprintln!("breadweb: could not save history: {error}");
                        }
                    }
                    HistorySave::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        send
    })
}

fn write_history(file: &Path, visits: &[Visit]) {
    #[cfg(test)]
    {
        if let Err(error) = save_json(file, &visits.to_vec()) {
            eprintln!("breadweb: could not save history: {error}");
        }
    }
    #[cfg(not(test))]
    {
        if let Err(error) =
            history_saver().send(HistorySave::Write(file.to_path_buf(), visits.to_vec()))
        {
            eprintln!("breadweb: could not save history: {error}");
        }
    }
}

/// Wait for history already queued to be written, such as on exit.
pub fn flush_history() {
    #[cfg(not(test))]
    {
        let (done, wait) = std::sync::mpsc::channel();
        if history_saver().send(HistorySave::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(1));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Visit {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub time: u64,
}

pub struct History {
    file: PathBuf,
    visits: Vec<Visit>,
}

impl History {
    const MOST: usize = 5000;

    pub fn load(profile: &Path) -> Self {
        let file = profile.join("history.json");
        let visits = load_json(&file).unwrap_or_default();
        Self { file, visits }
    }

    #[cfg(test)]
    fn visits(&self) -> &[Visit] {
        &self.visits
    }

    pub fn len(&self) -> usize {
        self.visits.len()
    }

    /// A finished visit. Recounting the same address moves it to the front and
    /// keeps the newest title, without adding a duplicate row.
    pub fn remember(&mut self, url: &str, title: &str) {
        if !usable(url) {
            return;
        }
        let title = if title.trim().is_empty() {
            url.to_owned()
        } else {
            title.to_owned()
        };
        let fresh = Visit {
            url: url.to_owned(),
            title,
            time: now(),
        };
        self.visits.retain(|v| v.url != url);
        self.visits.insert(0, fresh);
        self.visits.truncate(Self::MOST);
        write_history(&self.file, &self.visits);
    }

    /// Update the title of the newest entry if it is still the same page.
    pub fn retitle(&mut self, url: &str, title: &str) {
        if title.trim().is_empty() || !usable(url) {
            return;
        }
        if let Some(visit) = self.visits.iter_mut().find(|v| v.url == url) {
            if visit.title == title {
                return;
            }
            visit.title = title.to_owned();
            write_history(&self.file, &self.visits);
        }
    }

    pub fn search(&self, text: &str, most: usize) -> Vec<Visit> {
        let wanted = text.trim().to_lowercase();
        let tokens: Vec<&str> = wanted.split_whitespace().collect();
        self.visits
            .iter()
            .filter(|v| {
                tokens.is_empty()
                    || tokens.iter().all(|t| {
                        v.title.to_lowercase().contains(t) || v.url.to_lowercase().contains(t)
                    })
            })
            .take(most)
            .cloned()
            .collect()
    }

    pub fn remove(&mut self, url: &str) -> Option<(usize, Visit)> {
        let at = self.visits.iter().position(|v| v.url == url)?;
        let removed = self.visits.remove(at);
        write_history(&self.file, &self.visits);
        Some((at, removed))
    }

    pub fn restore(&mut self, at: usize, visit: Visit) {
        if !self.visits.iter().any(|v| v.url == visit.url) {
            self.visits.insert(at.min(self.visits.len()), visit);
            write_history(&self.file, &self.visits);
        }
    }

    pub fn clear(&mut self) {
        self.visits.clear();
        write_history(&self.file, &self.visits);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub time: u64,
}

pub struct Bookmarks {
    file: PathBuf,
    items: Vec<Bookmark>,
}

impl Bookmarks {
    pub fn load(profile: &Path) -> Self {
        let file = profile.join("bookmarks.json");
        let items = load_json(&file).unwrap_or_default();
        Self { file, items }
    }

    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn contains(&self, url: &str) -> bool {
        self.items.iter().any(|b| b.url == url)
    }

    /// Add or remove a page. Returns true when it is now a bookmark.
    pub fn toggle(&mut self, url: &str, title: &str) -> bool {
        if !usable(url) {
            return false;
        }
        if self.contains(url) {
            self.remove(url);
            return false;
        }
        let title = if title.trim().is_empty() {
            url.to_owned()
        } else {
            title.to_owned()
        };
        self.items.insert(
            0,
            Bookmark {
                url: url.to_owned(),
                title,
                time: now(),
            },
        );
        self.save();
        true
    }

    pub fn remove(&mut self, url: &str) -> Option<(usize, Bookmark)> {
        let at = self.items.iter().position(|b| b.url == url)?;
        let removed = self.items.remove(at);
        self.save();
        Some((at, removed))
    }

    pub fn restore(&mut self, at: usize, bookmark: Bookmark) {
        if !self.contains(&bookmark.url) {
            self.items.insert(at.min(self.items.len()), bookmark);
            self.save();
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.save();
    }

    pub fn search(&self, text: &str, most: usize) -> Vec<Bookmark> {
        let wanted = text.trim().to_lowercase();
        let tokens: Vec<&str> = wanted.split_whitespace().collect();
        self.items
            .iter()
            .filter(|b| {
                tokens.is_empty()
                    || tokens.iter().all(|t| {
                        b.title.to_lowercase().contains(t) || b.url.to_lowercase().contains(t)
                    })
            })
            .take(most)
            .cloned()
            .collect()
    }

    fn save(&self) {
        if let Err(error) = save_json(&self.file, &self.items) {
            eprintln!("breadweb: could not save bookmarks: {error}");
        }
    }

    /// Add bookmarks from a Netscape bookmark file, as other browsers export.
    pub fn import_html(&mut self, html: &str) -> usize {
        let mut added = 0;
        for line in html.lines() {
            let at = line.find("HREF=\"").or_else(|| line.find("href=\""));
            let Some(at) = at else { continue };
            let rest = &line[at + 6..];
            let Some(end) = rest.find('"') else { continue };
            let url = unescape_html(rest[..end].trim());
            let url = url.as_str();
            let after = &rest[end + 1..];
            let Some(gt) = after.find('>') else { continue };
            let rest = &after[gt + 1..];
            let lower = rest.to_ascii_lowercase();
            let title = match lower.find("</a>") {
                Some(end) => strip_tags(&rest[..end]),
                None => rest.trim().to_string(),
            };
            let title = unescape_html(&title);
            if !usable(url) {
                continue;
            }
            if !self.contains(url) {
                self.items.push(Bookmark {
                    url: url.to_owned(),
                    title: if title.is_empty() {
                        url.to_owned()
                    } else {
                        title
                    },
                    time: now(),
                });
                added += 1;
            }
        }
        if added > 0 {
            self.save();
        }
        added
    }

    /// Netscape bookmark file, as other browsers import and export.
    pub fn export_html(&self) -> String {
        let mut out = String::from(
            "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<meta charset=\"utf-8\">\n\
             <title>Bookmarks</title>\n<h1>Bookmarks</h1>\n<dl><p>\n",
        );
        for b in &self.items {
            let title = escape(&b.title);
            let url = escape(&b.url);
            out.push_str(&format!("    <DT><A HREF=\"{url}\">{title}</A>\n"));
        }
        out.push_str("</dl><p>\n");
        out
    }

    pub fn export_to(&self, folder: &Path) -> std::io::Result<PathBuf> {
        fs::create_dir_all(folder)?;
        let html = self.export_html();
        loop {
            let path = crate::saves::place(folder, "breadweb-bookmarks.html", |p| {
                p.symlink_metadata().is_ok()
            });
            let mut file = match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            if let Err(error) = file.write_all(html.as_bytes()) {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(error);
            }
            return Ok(path);
        }
    }
}

fn strip_tags(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in text.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn unescape_html(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("breadweb-browse-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn visits_are_newest_first_and_do_not_repeat() {
        let dir = folder("history");
        let mut h = History::load(&dir);
        h.remember("https://a.test/", "A");
        h.remember("https://b.test/", "B");
        h.remember("https://a.test/", "A again");
        assert_eq!(h.visits().len(), 2);
        assert_eq!(h.visits()[0].url, "https://a.test/");
        assert_eq!(h.visits()[0].title, "A again");
        assert_eq!(h.search("again", 10).len(), 1);
        assert_eq!(h.search("b.test", 10)[0].title, "B");
        h.retitle("https://a.test/", "Final");
        assert_eq!(History::load(&dir).visits()[0].title, "Final");
        h.remove("https://a.test/");
        assert_eq!(History::load(&dir).visits().len(), 1);
        h.clear();
        assert!(History::load(&dir).visits().is_empty());
        assert!(!usable("file:///tmp/a"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bookmarks_toggle_and_export() {
        let dir = folder("bookmarks");
        let mut b = Bookmarks::load(&dir);
        assert!(b.toggle("https://a.test/?x=1&y=2", "A & B"));
        assert!(b.contains("https://a.test/?x=1&y=2"));
        assert_eq!(b.search("a.test", 10).len(), 1);
        let html = b.export_html();
        assert!(html.contains("HREF=\"https://a.test/?x=1&amp;y=2\""));
        assert!(html.contains(">A &amp; B</A>"));
        assert!(!b.toggle("https://a.test/?x=1&y=2", "A"));
        assert!(!Bookmarks::load(&dir).contains("https://a.test/?x=1&y=2"));
        let html = "<DL><p>\n<DT><A HREF=\"https://c.test/?a=1&amp;b=2\">C &amp; D</A>\n                    <DT><A HREF=\"https://a.test/\">A</A>\n";
        assert_eq!(b.import_html(html), 2);
        assert_eq!(b.import_html(html), 0);
        assert!(b.contains("https://c.test/?a=1&b=2"));
        let found = b.search("c.test", 5);
        assert_eq!(found[0].title, "C & D");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_export_preserves_the_previous_backup() {
        let dir = folder("backup");
        let mut bookmarks = Bookmarks::load(&dir);
        let downloads = dir.join("Downloads");
        bookmarks.toggle("https://first.test/", "First");
        let first = bookmarks.export_to(&downloads).unwrap();
        bookmarks.remove("https://first.test/");
        let second = bookmarks.export_to(&downloads).unwrap();
        assert_eq!(first, downloads.join("breadweb-bookmarks.html"));
        assert_eq!(second, downloads.join("breadweb-bookmarks (1).html"));
        assert!(
            fs::read_to_string(first)
                .unwrap()
                .contains("https://first.test/")
        );
        assert!(
            !fs::read_to_string(second)
                .unwrap()
                .contains("https://first.test/")
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
