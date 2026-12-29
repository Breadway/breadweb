//! Lets the desktop's search find tabs, bookmarks and history, and open them.
//!
//! It listens on a socket that only this user can open. Each line is a request,
//! and is answered with one line. Private spaces are never in an answer.

use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};

const LONGEST_LINE: u64 = 16 * 1024;
const PATIENCE: Duration = Duration::from_secs(2);
/// More than this at once is not a person searching.
const MOST: usize = 16;
static ASKING: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Query {
        query: String,
        #[serde(default = "few")]
        limit: usize,
    },
    Open {
        url: String,
    },
    Show {
        tab: i32,
    },
    /// Be told of the downloads, now and each time they change.
    Follow,
    /// Pause every download, or go on with them.
    Pause {
        on: bool,
    },
}

/// What was told last, and who is told.
static TOLD: Mutex<(String, Vec<mpsc::Sender<String>>)> = Mutex::new((String::new(), Vec::new()));

/// Tell the desktop about the downloads. This never waits for anyone.
pub fn tell(news: &Value) {
    let line = news.to_string();
    if let Ok(mut told) = TOLD.lock()
        && told.0 != line
    {
        told.1.retain(|to| to.send(line.clone()).is_ok());
        told.0 = line;
    }
}

fn follow(mut stream: UnixStream) -> std::io::Result<()> {
    let (send, news) = mpsc::channel();
    if let Ok(mut told) = TOLD.lock() {
        if told.0.is_empty() {
            told.0 = json!({ "downloads": [] }).to_string();
        }
        told.1.push(send);
        // To everyone, as that is how one that has left is noticed.
        let line = told.0.clone();
        told.1.retain(|to| to.send(line.clone()).is_ok());
    }
    for line in news {
        writeln!(stream, "{line}")?;
    }
    Ok(())
}

fn few() -> usize {
    6
}

/// Takes the socket away again, and holds the instance lock until then.
pub struct Serving(PathBuf, #[allow(dead_code)] std::fs::File);

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

const LOCK_EX: i32 = 2;
const LOCK_NB: i32 = 4;

fn instance_lock(path: &PathBuf) -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .ok()?;
    // SAFETY: the descriptor belongs to the file for the life of this call.
    if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
        Some(file)
    } else {
        None
    }
}

/// `answer` runs on the window's thread.
pub fn start(answer: fn(Request) -> Value) -> Option<Serving> {
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let path = dir.join("breadweb.sock");
    // One running copy per desktop session. The kernel releases the lock if it
    // is killed, so a stale socket left by a crash can be replaced safely.
    let lock = instance_lock(&dir.join("breadweb.lock"))?;
    let _ = std::fs::remove_file(&path);
    let made = UnixListener::bind(&path).and_then(|socket| {
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600))?;
        Ok(socket)
    });
    let socket = match made {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("breadweb: {}: {error}", path.display());
            return None;
        }
    };
    std::thread::spawn(move || {
        for stream in socket.incoming().flatten() {
            if ASKING.fetch_add(1, Ordering::Relaxed) >= MOST {
                ASKING.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            std::thread::spawn(move || {
                let _ = talk(stream, answer);
                ASKING.fetch_sub(1, Ordering::Relaxed);
            });
        }
    });
    Some(Serving(path, lock))
}

fn talk(mut stream: UnixStream, answer: fn(Request) -> Value) -> std::io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new((&stream).take(LONGEST_LINE)).read_line(&mut line)?;
    let reply = match serde_json::from_str::<Request>(&line) {
        Err(error) => json!({ "error": error.to_string() }),
        Ok(Request::Follow) => return follow(stream),
        Ok(request) => {
            let (send, receive) = mpsc::channel();
            let asked = slint::invoke_from_event_loop(move || {
                let _ = send.send(answer(request));
            });
            let reply = asked
                .ok()
                .and_then(|()| receive.recv_timeout(PATIENCE).ok());
            reply.unwrap_or_else(|| json!({ "error": "breadweb is busy" }))
        }
    };
    writeln!(stream, "{reply}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_read() {
        let read = |text| serde_json::from_str::<Request>(text).ok();
        let query = Request::Query {
            query: "a".into(),
            limit: 6,
        };
        assert_eq!(read(r#"{"type":"query","query":"a"}"#), Some(query));
        assert_eq!(
            read(r#"{"type":"show","tab":3}"#),
            Some(Request::Show { tab: 3 })
        );
        assert_eq!(read(r#"{"type":"follow"}"#), Some(Request::Follow));
        assert_eq!(read(r#"{"type":"run","command":"a"}"#), None);
    }
}
