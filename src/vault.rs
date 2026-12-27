//! Talks to breadweb-vault, the separate program that keeps the passwords.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    os::unix::{net::UnixStream, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use serde_json::Value;

pub type Reply = Result<Value, String>;
type Done = Box<dyn FnOnce(Reply)>;

thread_local! {
    static WAITING: RefCell<HashMap<u64, Done>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

fn connect() -> Result<UnixStream, String> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let socket = PathBuf::from(folder).join("breadweb/vault.sock");
    if let Ok(stream) = UnixStream::connect(&socket) {
        return Ok(stream);
    }
    let program = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("breadweb-vault");
    if !program.exists() {
        return Err("The Bitwarden add-on is not installed".into());
    }
    let mut child = Command::new(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // It goes on when breadweb closes.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("The vault did not start: {e}"))?;
    std::thread::spawn(move || child.wait());
    for _ in 0..200 {
        if let Ok(stream) = UnixStream::connect(&socket) {
            return Ok(stream);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("The vault did not start".into())
}

fn send(request: &Value) -> Reply {
    let mut stream = connect()?;
    let wrong = |e: std::io::Error| format!("The vault did not answer: {e}");
    let limit = Some(Duration::from_secs(60));
    stream.set_read_timeout(limit).map_err(wrong)?;
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(wrong)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(wrong)?;
    let reply: Value =
        serde_json::from_str(&line).map_err(|_| "The vault did not answer".to_owned())?;
    match reply["error"].as_str() {
        Some(error) => Err(error.into()),
        None => Ok(reply),
    }
}

/// Ask, without holding up the window. `done` runs on this thread.
pub fn ask(request: Value, done: impl FnOnce(Reply) + 'static) {
    let id = NEXT.replace(NEXT.get() + 1);
    WAITING.with_borrow_mut(|all| all.insert(id, Box::new(done)));
    std::thread::spawn(move || {
        let reply = send(&request);
        let _ = slint::invoke_from_event_loop(move || {
            let done = WAITING.with_borrow_mut(|all| all.remove(&id));
            if let Some(done) = done {
                done(reply);
            }
        });
    });
}
