//! Browser-wide preferences and per-site zoom levels.

use std::{
    collections::HashMap,
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

static HTTPS_ONLY: AtomicBool = AtomicBool::new(false);

pub fn https_only() -> bool {
    HTTPS_ONLY.load(Ordering::Relaxed)
}

pub fn set_https_only(on: bool) {
    HTTPS_ONLY.store(on, Ordering::Relaxed);
}

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub https_only: bool,
    pub block_ads: bool,
    /// Sites where ads are not blocked, by host.
    pub ads_allowed: Vec<String>,
    pub do_not_track: bool,
    pub sponsorblock: bool,
    /// The name of a search engine in `words`.
    pub engine: String,
    pub suggestions: bool,
    /// Open the tabs of last time. Essentials always come back.
    pub reopen_tabs: bool,
    pub dark_sites: bool,
    pub offer_logins: bool,
    /// Where downloads go, if not in the desktop's own folder for them.
    pub downloads: Option<PathBuf>,
    pub zooms: HashMap<String, f64>,
    #[serde(skip)]
    file: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            https_only: false,
            block_ads: true,
            ads_allowed: Vec::new(),
            do_not_track: true,
            sponsorblock: true,
            engine: "Google".into(),
            suggestions: true,
            reopen_tabs: true,
            dark_sites: true,
            offer_logins: true,
            downloads: None,
            zooms: HashMap::new(),
            file: PathBuf::new(),
        }
    }
}

impl Settings {
    pub fn load(profile: &Path) -> Self {
        let file = profile.join("settings.json");
        let mut value: Self = fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        value.file = file;
        value
    }

    pub fn save(&self) -> Result<(), String> {
        if self.file.as_os_str().is_empty() {
            return Ok(());
        }
        let new = self.file.with_extension("new");
        let write = || -> std::io::Result<()> {
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&new)?;
            out.write_all(&serde_json::to_vec_pretty(self)?)?;
            fs::rename(new, &self.file)
        };
        write().map_err(|error| {
            eprintln!("breadweb: could not save settings: {error}");
            format!("Could not save settings: {error}")
        })
    }

    pub fn zoom(&self, origin: &str) -> f64 {
        self.zooms.get(origin).copied().unwrap_or(1.0)
    }

    pub fn set_zoom(&mut self, origin: &str, zoom: f64) -> Result<(), String> {
        if (zoom - 1.0).abs() < 0.001 {
            self.zooms.remove(origin);
        } else {
            self.zooms
                .insert(origin.to_owned(), (zoom * 100.0).round() / 100.0);
        }
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_is_kept_per_site() {
        let dir = std::env::temp_dir().join(format!("breadweb-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut s = Settings::load(&dir);
        assert_eq!(s.zoom("https://a.test"), 1.0);
        assert!(s.block_ads);
        assert!(s.set_zoom("https://a.test", 1.25).is_ok());
        s.https_only = true;
        assert!(s.save().is_ok());
        let back = Settings::load(&dir);
        assert_eq!(back.zoom("https://a.test"), 1.25);
        assert_eq!(back.zoom("https://b.test"), 1.0);
        assert!(back.https_only);
        // One from before there were more settings.
        fs::write(dir.join("settings.json"), r#"{"block_ads":false}"#).unwrap();
        let old = Settings::load(&dir);
        assert!(!old.block_ads && old.reopen_tabs && old.engine == "Google");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_save_can_be_retried() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("breadweb-settings-error-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let locked = dir.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        let file = locked.join("settings.json");
        let mut s = Settings::load(&dir);
        s.file = file.clone();
        s.engine = "DuckDuckGo".into();
        assert!(s.save().is_err());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(s.save().is_ok());
        let loaded: Settings = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(loaded.engine, "DuckDuckGo");
        fs::remove_dir_all(dir).unwrap();
    }
}
