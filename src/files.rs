//! Files that the user gives to pages, chosen in the desktop's own window.

use std::path::PathBuf;

use anyhow::Result;
use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Want {
    One,
    Several,
    Folder,
    /// A place for a new file.
    Save,
}

pub struct Ask {
    pub want: Want,
    pub title: String,
    /// The name of a new file.
    pub name: String,
    /// Kinds such as `image/*`, or endings such as `.png`.
    pub kinds: Vec<String>,
}

fn filter(kinds: &[String]) -> Option<FileFilter> {
    let mut filter = FileFilter::new("Files this page takes");
    let mut any = false;
    for kind in kinds.iter().map(|k| k.trim()) {
        if kind.contains('/') {
            filter = filter.mimetype(kind);
        } else if let Some(end) = kind.strip_prefix('.') {
            // The chooser tells upper case from lower case.
            let both = end.chars().map(|c| {
                if c.is_ascii_alphabetic() {
                    format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
                } else {
                    c.to_string()
                }
            });
            filter = filter.glob(&format!("*.{}", both.collect::<String>()));
        } else {
            continue;
        }
        any = true;
    }
    any.then_some(filter)
}

async fn choose(ask: Ask) -> Result<Vec<PathBuf>> {
    let title = (!ask.title.is_empty()).then_some(ask.title.as_str());
    let all = FileFilter::new("All files").glob("*");
    let filters = filter(&ask.kinds).into_iter().chain([all]);
    let answer = if ask.want == Want::Save {
        SelectedFiles::save_file()
            .title(title.unwrap_or("Save"))
            .current_name(ask.name.as_str())
            .filters(filters)
            .send()
            .await?
    } else {
        let mut request = SelectedFiles::open_file()
            .title(title.unwrap_or("Choose what to send"))
            .multiple(ask.want == Want::Several)
            .directory(ask.want == Want::Folder);
        if ask.want != Want::Folder {
            request = request.filters(filters);
        }
        request.send().await?
    };
    let chosen = answer.response()?;
    Ok(chosen
        .uris()
        .iter()
        .filter_map(|u| path(u.as_str()))
        .collect())
}

/// The path in a `file://` address.
fn path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?.as_bytes();
    if rest.first() != Some(&b'/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(rest.len());
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == b'%' {
            let hex = std::str::from_utf8(rest.get(i + 1..i + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(rest[i]);
            i += 1;
        }
    }
    Some(std::ffi::OsString::from_vec(bytes).into())
}

/// Ask, without holding up the window. `done` runs on its thread, and is told
/// of no files if the user chose none.
pub fn ask(ask: Ask, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let chosen = match runtime {
            Ok(runtime) => runtime.block_on(choose(ask)),
            Err(error) => Err(error.into()),
        };
        let chosen = chosen.unwrap_or_else(|error| {
            use ashpd::{Error, desktop::ResponseError};
            let cancelled = matches!(
                error.downcast_ref(),
                Some(Error::Response(ResponseError::Cancelled))
            );
            if !cancelled {
                eprintln!("breadweb: the file chooser did not open: {error}");
            }
            Vec::new()
        });
        let _ = slint::invoke_from_event_loop(move || done(chosen));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_become_paths() {
        assert_eq!(
            path("file:///a/b%20c%C3%A9.txt"),
            Some("/a/b cé.txt".into())
        );
        assert_eq!(path("file://host/a"), None);
        assert_eq!(path("https://example.com/a"), None);
        assert_eq!(path("file:///a%2"), None);
    }

    #[test]
    fn unknown_kinds_do_not_hide_files() {
        assert!(filter(&["image/*".into()]).is_some());
        assert_eq!(
            filter(&[".PnG".into()]).unwrap().pattern_filters(),
            ["*.[pP][nN][gG]"]
        );
        assert!(filter(&["".into(), "odd".into()]).is_none());
    }
}
