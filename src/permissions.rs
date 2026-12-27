//! Site permission decisions, kept between runs.

use std::{
    collections::HashMap,
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

struct Store {
    file: PathBuf,
    map: HashMap<String, bool>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(Store {
            file: PathBuf::new(),
            map: HashMap::new(),
        })
    })
}

fn key(origin: &str, kind: &str) -> String {
    format!("{origin}\t{kind}")
}

pub fn init(profile: &Path) {
    let file = profile.join("permissions.json");
    let map = fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str::<HashMap<String, bool>>(&text).ok())
        .unwrap_or_default();
    if let Ok(mut guard) = store().lock() {
        guard.file = file;
        guard.map = map;
    }
}

pub fn decision(origin: &str, kind: &str) -> Option<bool> {
    let guard = store().lock().ok()?;
    guard.map.get(&key(origin, kind)).copied()
}

pub fn remember(origin: &str, kind: &str, allow: bool) {
    let Ok(mut guard) = store().lock() else {
        return;
    };
    guard.map.insert(key(origin, kind), allow);
    save(&guard);
}

pub fn clear() {
    let Ok(mut guard) = store().lock() else {
        return;
    };
    guard.map.clear();
    save(&guard);
}

fn save(guard: &Store) {
    if guard.file.as_os_str().is_empty() {
        return;
    }
    let new = guard.file.with_extension("new");
    let write = || -> std::io::Result<()> {
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        out.write_all(&serde_json::to_vec(&guard.map).unwrap_or_default())?;
        fs::rename(new, &guard.file)
    };
    if let Err(error) = write() {
        eprintln!("breadweb: could not save permissions: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_are_remembered_per_site() {
        let dir = std::env::temp_dir().join(format!("breadweb-perm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        init(&dir);
        clear();
        assert_eq!(decision("https://a.test", "media:1"), None);
        remember("https://a.test", "media:1", true);
        remember("https://b.test", "media:1", false);
        assert_eq!(decision("https://a.test", "media:1"), Some(true));
        assert_eq!(decision("https://b.test", "media:1"), Some(false));
        init(&dir);
        assert_eq!(decision("https://a.test", "media:1"), Some(true));
        clear();
        assert_eq!(decision("https://a.test", "media:1"), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
