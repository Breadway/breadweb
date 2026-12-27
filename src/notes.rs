//! Keeps pages, links and selections as notes, in the file that breadpad uses.

use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, time::SystemTime};

use serde_json::json;

/// Nobody wants a whole book in a note.
const LONGEST: usize = 20_000;

fn folder() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    data.filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local/share")
        })
        .join("breadpad")
}

/// What a note says: what was selected, and where it is from.
pub fn body(selected: &str, title: &str, url: &str) -> String {
    let mut selected = selected.trim();
    if let Some((end, _)) = selected.char_indices().nth(LONGEST) {
        selected = &selected[..end];
    }
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let from = match title.as_str() {
        "" => url.to_owned(),
        title if title == url => url.to_owned(),
        title => format!("{title}\n{url}"),
    };
    if selected.is_empty() {
        from
    } else {
        format!("{selected}\n\n{from}")
    }
}

pub fn keep(body: &str) -> std::io::Result<()> {
    let folder = folder();
    fs::create_dir_all(&folder)?;
    let now = humantime::format_rfc3339_millis(SystemTime::now()).to_string();
    let id: String = crate::fields::token().chars().take(12).collect();
    let note = json!({
        "id": id, "body": body, "type": "note", "time": null, "rrule": null, "done": false,
        "workspace": null, "created": now, "snoozed_until": null, "completed": null,
        "tags": [], "caldav_uid": null,
    });
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(folder.join("notes.jsonl"))?;
    // In one write, so that another writer cannot land in the middle.
    file.write_all(format!("{note}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_say_where_they_are_from() {
        let url = "https://a.test/";
        assert_eq!(body("", "A\n page", url), "A page\nhttps://a.test/");
        assert_eq!(body(" rye ", "", url), "rye\n\nhttps://a.test/");
        assert_eq!(body("", url, url), url);
        let long = "é".repeat(LONGEST + 5);
        assert_eq!(body(&long, "", "u").chars().count(), LONGEST + 3);
    }
}
