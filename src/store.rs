//! Small profile files, written so a crash cannot leave them empty.

use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

/// Writes a temporary file, flushes it and its folder, then replaces the old one.
pub fn save_bytes(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let new = file.with_extension("new");
    let written = (|| -> std::io::Result<()> {
        let mut out = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        out.write_all(bytes)?;
        out.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&new);
        return Err(error);
    }
    fs::rename(&new, file)?;
    if let Some(parent) = file.parent()
        && let Ok(folder) = File::open(parent)
    {
        let _ = folder.sync_all();
    }
    Ok(())
}

pub fn save_json<T: Serialize>(file: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    save_bytes(file, &bytes)
}

/// A fresh name for an unreadable file, without replacing an earlier copy.
pub fn broken_path(file: &Path) -> PathBuf {
    let first = PathBuf::from(format!("{}.broken", file.display()));
    if !first.exists() {
        return first;
    }
    for number in 1.. {
        let next = PathBuf::from(format!("{}.broken.{number}", file.display()));
        if !next.exists() {
            return next;
        }
    }
    first
}

/// Loads JSON, keeping a copy of an unreadable file instead of silently losing it.
pub fn load_json<T: DeserializeOwned>(file: &Path) -> Option<T> {
    let text = fs::read_to_string(file).ok()?;
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            let broken = broken_path(file);
            let _ = fs::copy(file, &broken);
            eprintln!(
                "breadweb: {} could not be read ({error}); a copy is kept as {}",
                file.display(),
                broken.display()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_json_is_kept_and_good_json_is_replaced_safely() {
        let dir = std::env::temp_dir().join(format!("breadweb-store-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.json");
        fs::write(&file, "{not json").unwrap();
        assert_eq!(load_json::<Vec<String>>(&file), None);
        assert_eq!(
            fs::read_to_string(dir.join("test.json.broken")).unwrap(),
            "{not json"
        );
        fs::write(&file, "also bad").unwrap();
        assert_eq!(load_json::<Vec<String>>(&file), None);
        assert_eq!(
            fs::read_to_string(dir.join("test.json.broken.1")).unwrap(),
            "also bad"
        );
        save_json(&file, &vec!["one".to_string()]).unwrap();
        assert_eq!(
            load_json::<Vec<String>>(&file),
            Some(vec!["one".to_string()])
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_save_can_be_retried() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("breadweb-store-error-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let locked = dir.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        let file = locked.join("data.json");
        assert!(save_json(&file, &vec!["lost".to_string()]).is_err());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        save_json(&file, &vec!["kept".to_string()]).unwrap();
        assert_eq!(
            load_json::<Vec<String>>(&file),
            Some(vec!["kept".to_string()])
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
