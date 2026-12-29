//! Keeps a Bitwarden vault ready for breadweb.
//!
//! It listens on a socket that only this user can open. Each line is a request,
//! and is answered with one line. Passwords leave it one at a time.

mod save;
mod site;
mod vault;

use std::{
    collections::HashMap,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Mutex,
};
use url::Url;
use zeroize::Zeroizing;

use vault::{LoggedIn, PasskeyFields, Secret, Vault};

const LONGEST_LINE: u64 = 64 * 1024;
/// What breadlock tells breadd once the screen is locked.
const SCREEN_LOCKED: &str = "bread.lock.locked";
const SYNC_EVERY: Duration = Duration::from_secs(30 * 60);

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
enum Request {
    Status,
    Login {
        #[serde(default)]
        server: String,
        email: String,
        password: Secret,
        code: Option<Secret>,
        kind: Option<u32>,
    },
    Unlock {
        password: Secret,
    },
    UnlockPin {
        pin: Secret,
    },
    /// Without one, the PIN is taken away.
    SetPin {
        pin: Option<Secret>,
    },
    Lock,
    Logout,
    Sync,
    List {
        page: Option<Url>,
    },
    Fill {
        id: String,
        page: Url,
        password: Option<Secret>,
    },
    Copy {
        id: String,
        part: String,
        password: Option<Secret>,
    },
    View {
        id: String,
        password: Option<Secret>,
    },
    /// Without an id, it is a new item. Parts that are not given stay.
    SaveItem {
        id: Option<String>,
        kind: String,
        name: String,
        parts: HashMap<String, Secret>,
        password: Option<Secret>,
    },
    FillItem {
        id: String,
        page: Url,
        password: Option<Secret>,
    },
    /// Puts it in the trash.
    Delete {
        id: String,
        password: Option<Secret>,
    },
    /// What is in the trash.
    Trash,
    Restore {
        id: String,
    },
    /// Deletes something in the trash for good.
    Purge {
        id: String,
        password: Option<Secret>,
    },
    Favourite {
        id: String,
        on: bool,
    },
    Generate {
        #[serde(default)]
        style: save::Style,
        length: Option<usize>,
    },
    Check {
        page: Url,
        user: String,
        secret: Secret,
    },
    PasskeyList {
        rp_id: String,
    },
    PasskeyGet {
        id: String,
        index: usize,
        password: Option<Secret>,
    },
    PasskeyCounter {
        id: String,
        index: usize,
        counter: u32,
        password: Option<Secret>,
    },
    PasskeySave {
        id: Option<String>,
        name: String,
        page: Url,
        rp_id: String,
        rp_name: String,
        user_name: String,
        user_display_name: String,
        user_handle: String,
        credential_id: String,
        private_key: Secret,
        sign_count: u32,
        discoverable: bool,
        password: Option<Secret>,
    },
    /// Without an id, it is a new login.
    Save {
        id: Option<String>,
        name: String,
        user: String,
        /// What it becomes. Without one, it stays as it is.
        secret: Option<Secret>,
        page: Option<Url>,
        password: Option<Secret>,
    },
}

struct Shared {
    vault: Mutex<Vault>,
    used: Mutex<Instant>,
    /// How long it stays open without being used.
    patience: Duration,
}

async fn sync(all: &Shared) -> Result<()> {
    let tokens = all.vault.lock().await.tokens().context("log in first")?;
    let fresh = vault::ask(&tokens.0, &tokens.1).await?;
    all.vault.lock().await.take(&tokens, fresh)
}

/// Get what rbw leaves out of a sync.
async fn refresh_extras(all: &Shared) -> Result<()> {
    let (account, (server, access, refresh)) = {
        let vault = all.vault.lock().await;
        (vault.account(), vault.api()?)
    };
    let extras = match save::fetch_extras(&server, &access).await? {
        save::Synced::Done(extras) => extras,
        save::Synced::Unauthorized => {
            // The short-lived token may have run out; a sync gets a new one.
            let tokens = (access, refresh);
            let fresh = vault::ask(&tokens.0, &tokens.1).await?;
            all.vault.lock().await.take(&tokens, fresh)?;
            let access = all.vault.lock().await.access_token()?;
            match save::fetch_extras(&server, &access).await? {
                save::Synced::Done(extras) => extras,
                save::Synced::Unauthorized => {
                    anyhow::bail!("the server refused the login, so log in again")
                }
            }
        }
    };
    all.vault.lock().await.set_extras(&account, extras);
    Ok(())
}

/// Do something with an item, with a new token if this one has run out.
async fn act(all: &Shared, place: &str, act: save::Act) -> Result<()> {
    let tokens = all.vault.lock().await.tokens().context("log in first")?;
    if save::act(place, act, &tokens.0).await.is_err() {
        sync(all).await.context("the server did not answer")?;
        let tokens = all.vault.lock().await.tokens().context("log in first")?;
        save::act(place, act, &tokens.0).await?;
    }
    Ok(())
}

async fn answer(all: &Shared, request: Request) -> Result<Value> {
    // Being looked at is not being used.
    if !matches!(request, Request::Status | Request::Sync) {
        *all.used.lock().await = Instant::now();
    }
    let request = match request {
        Request::PasskeyList { rp_id } => {
            let loaded = all.vault.lock().await.raw_passkeys_loaded();
            if !loaded && let Err(error) = refresh_extras(all).await {
                let still = all.vault.lock().await.raw_passkeys_loaded();
                if !still {
                    return Err(error.context("the passkeys could not be loaded"));
                }
            }
            let vault = all.vault.lock().await;
            return Ok(json!({ "passkeys": vault.list_passkeys(&rp_id)? }));
        }
        Request::PasskeyGet {
            id,
            index,
            password,
        } => {
            let vault = all.vault.lock().await;
            let password = password.as_ref().map(|p| p.as_str());
            let secret = tokio::task::block_in_place(|| vault.passkey(&id, index, password))?;
            return Ok(json!(secret));
        }
        Request::PasskeyCounter {
            id,
            index,
            counter,
            password,
        } => {
            let (server, key_check, sealed, tokens) = {
                let vault = all.vault.lock().await;
                let password = password.as_ref().map(|p| p.as_str());
                let (server, key_check, sealed) = tokio::task::block_in_place(|| {
                    vault.passkey_counter(&id, index, counter, password)
                })?;
                (
                    server,
                    key_check,
                    sealed,
                    vault.tokens().context("log in first")?,
                )
            };
            save::Draft::send_counter(
                &server,
                &id,
                key_check.as_deref(),
                index,
                &sealed,
                &tokens.0,
            )
            .await?;
            all.vault.lock().await.set_raw_counter(&id, index, &sealed);
            return Ok(json!({}));
        }
        Request::PasskeySave {
            id,
            name,
            page,
            rp_id,
            rp_name,
            user_name,
            user_display_name,
            user_handle,
            credential_id,
            private_key,
            sign_count,
            discoverable,
            password,
        } => {
            sync(all).await.context("the server did not answer")?;
            let (draft, tokens) = {
                let vault = all.vault.lock().await;
                let made = PasskeyFields {
                    credential_id,
                    private_key: private_key.to_string(),
                    rp_id,
                    rp_name,
                    user_name,
                    user_display_name,
                    user_handle,
                    counter: sign_count,
                    discoverable,
                };
                let password = password.as_ref().map(|p| p.as_str());
                let draft = tokio::task::block_in_place(|| {
                    vault.passkey_draft(id.as_deref(), &name, &page, &made, password)
                })?;
                (draft, vault.tokens().context("log in first")?)
            };
            save::Draft::send_passkey(
                &draft.server,
                draft.id.as_deref(),
                draft.key_check.as_deref(),
                &draft.fido,
                draft.new_name.as_deref().unwrap_or_default(),
                &draft.new_user,
                &draft.new_uri,
                &tokens.0,
            )
            .await?;
            // Saved; getting in step is a bonus.
            let _ = sync(all).await;
            return Ok(json!({}));
        }
        other => other,
    };
    let text = |s: &Option<Secret>| s.as_ref().map(|s| s.to_string()).map(Zeroizing::new);
    let mut vault = match request {
        Request::Sync => {
            sync(all).await?;
            refresh_extras(all).await?;
            return Ok(json!({}));
        }
        Request::Save {
            id,
            name,
            user,
            secret,
            page,
            password,
        } => {
            // The newest version is the one to change.
            sync(all).await.context("the server did not answer")?;
            let (draft, tokens) = {
                let vault = all.vault.lock().await;
                let password = password.as_ref().map(|p| p.as_str());
                let secret = secret.as_ref().map(|s| s.as_str());
                let draft = tokio::task::block_in_place(|| {
                    vault.draft(id.as_deref(), &name, &user, secret, page.as_ref(), password)
                })?;
                (draft, vault.tokens().context("log in first")?)
            };
            draft.send(&tokens.0).await?;
            // It is saved by now, even if this fails.
            let _ = sync(all).await;
            return Ok(json!({}));
        }
        Request::Generate { style, length } => {
            return Ok(json!({ "text": *save::generate(style, length) }));
        }
        Request::SaveItem {
            id,
            kind,
            name,
            parts,
            password,
        } => {
            sync(all).await.context("the server did not answer")?;
            let (draft, tokens) = {
                let vault = all.vault.lock().await;
                let password = password.as_ref().map(|p| p.as_str());
                let draft = tokio::task::block_in_place(|| {
                    vault.item_draft(id.as_deref(), &kind, &name, &parts, password)
                })?;
                (draft, vault.tokens().context("log in first")?)
            };
            draft.send(&tokens.0).await?;
            let _ = sync(all).await;
            return Ok(json!({}));
        }
        Request::Delete { id, password } => {
            let place = {
                let vault = all.vault.lock().await;
                let password = password.as_ref().map(|p| p.as_str());
                tokio::task::block_in_place(|| vault.place(&id, password))?
            };
            act(all, &place, save::Act::Trash).await?;
            let _ = sync(all).await;
            return Ok(json!({}));
        }
        Request::Trash => {
            refresh_extras(all).await?;
            return Ok(json!({ "items": all.vault.lock().await.trash()? }));
        }
        Request::Restore { id } => {
            let place = all.vault.lock().await.trashed_place(&id, false, None)?;
            act(all, &place, save::Act::Restore).await?;
            let _ = sync(all).await;
            let _ = refresh_extras(all).await;
            return Ok(json!({}));
        }
        Request::Purge { id, password } => {
            // It may have been restored somewhere else since.
            refresh_extras(all).await?;
            let place = {
                let vault = all.vault.lock().await;
                let password = password.as_ref().map(|p| p.as_str());
                tokio::task::block_in_place(|| vault.trashed_place(&id, true, password))?
            };
            act(all, &place, save::Act::Purge).await?;
            return Ok(json!({}));
        }
        Request::Favourite { id, on } => {
            let place = all.vault.lock().await.listed_place(&id)?;
            act(all, &place, save::Act::Favourite(on)).await?;
            all.vault.lock().await.set_favourite(&id, on);
            return Ok(json!({}));
        }
        _ => all.vault.lock().await,
    };
    Ok(match request {
        Request::Status => {
            let (email, server) = vault.account();
            json!({ "state": vault.state(), "email": email, "server": server, "pin": vault.has_pin() })
        }
        Request::Login {
            server,
            email,
            password,
            code,
            kind,
        } => {
            let code = code.as_ref().map(|c| (kind.unwrap_or(0), c.as_str()));
            let done = vault.login(&server, &email, &password, code).await?;
            match done {
                LoggedIn::Yes => {
                    drop(vault);
                    // Without it, only the favourites are missing.
                    let _ = refresh_extras(all).await;
                    json!({})
                }
                LoggedIn::Code(kind, from) => json!({ "code_from": from, "kind": kind }),
            }
        }
        Request::Unlock { password } => {
            tokio::task::block_in_place(|| vault.unlock(&password))?;
            json!({})
        }
        Request::UnlockPin { pin } => {
            tokio::task::block_in_place(|| vault.unlock_with_pin(&pin))?;
            json!({})
        }
        Request::SetPin { pin } => {
            let pin = pin.as_ref().map(|p| p.as_str());
            tokio::task::block_in_place(|| vault.set_pin(pin))?;
            json!({})
        }
        Request::Lock => {
            vault.lock();
            json!({})
        }
        Request::Logout => {
            vault.logout()?;
            json!({})
        }
        Request::List { page } => {
            let (logins, here) = vault.list(page.as_ref())?;
            json!({ "logins": logins, "here": here })
        }
        Request::Check { page, user, secret } => {
            let (offer, login) =
                tokio::task::block_in_place(|| vault.check(&page, &user, &secret))?;
            json!({ "offer": offer, "login": login })
        }
        Request::Fill { id, page, password } => {
            let password = text(&password);
            let password = password.as_ref().map(|p| p.as_str());
            let (user, secret, code) =
                tokio::task::block_in_place(|| vault.fill(&id, &page, password))?;
            json!({ "user": *user, "password": *secret, "code": *code })
        }
        Request::FillItem { id, page, password } => {
            let password = text(&password);
            let password = password.as_ref().map(|p| p.as_str());
            let (kind, parts) =
                tokio::task::block_in_place(|| vault.fill_item(&id, &page, password))?;
            json!({ "kind": kind, "parts": parts })
        }
        Request::View { id, password } => {
            let password = text(&password);
            let password = password.as_ref().map(|p| p.as_str());
            let parts = tokio::task::block_in_place(|| vault.view(&id, password))?;
            json!({ "parts": parts })
        }
        Request::Copy { id, part, password } => {
            let password = text(&password);
            let password = password.as_ref().map(|p| p.as_str());
            let secret = tokio::task::block_in_place(|| vault.copy(&id, &part, password))?;
            json!({ "text": *secret })
        }
        Request::Sync
        | Request::Save { .. }
        | Request::Generate { .. }
        | Request::Delete { .. }
        | Request::Trash
        | Request::Restore { .. }
        | Request::Purge { .. }
        | Request::Favourite { .. }
        | Request::SaveItem { .. }
        | Request::PasskeyList { .. }
        | Request::PasskeyGet { .. }
        | Request::PasskeyCounter { .. }
        | Request::PasskeySave { .. } => {
            unreachable!("answered above")
        }
    })
}

async fn serve(all: Arc<Shared>, stream: UnixStream) -> Result<()> {
    // SAFETY: it only returns a number.
    let me = unsafe { libc::getuid() };
    ensure!(stream.peer_cred()?.uid() == me, "another user connected");
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    loop {
        let mut line = Zeroizing::new(String::new());
        let length = (&mut read).take(LONGEST_LINE).read_line(&mut line).await?;
        if length == 0 {
            return Ok(());
        }
        ensure!(line.ends_with('\n'), "a line is too long");
        let reply = match serde_json::from_str::<Request>(&line) {
            // What was sent may be secret, so it is not repeated.
            Err(_) => json!({ "error": "that request is not understood" }),
            Ok(request) => match answer(&all, request).await {
                Ok(reply) => reply,
                Err(error) => json!({ "error": format!("{error:#}") }),
            },
        };
        let mut reply = Zeroizing::new(reply.to_string());
        reply.push('\n');
        write.write_all(reply.as_bytes()).await?;
    }
}

/// Lock whenever the screen does, for as long as breadd is there to tell.
async fn follow_screen(all: &Shared) -> Result<()> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let path = PathBuf::from(folder).join("bread/breadd.sock");
    let (read, mut write) = UnixStream::connect(path).await?.into_split();
    let request = json!({
        "id": "breadweb-vault",
        "method": "events.subscribe",
        "params": { "filter": SCREEN_LOCKED },
    });
    write.write_all(format!("{request}\n").as_bytes()).await?;
    let mut read = BufReader::new(read);
    loop {
        let mut line = String::new();
        if (&mut read).take(LONGEST_LINE).read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let event = serde_json::from_str::<Value>(&line).unwrap_or_default();
        if event["event"] == SCREEN_LOCKED {
            all.vault.lock().await.lock();
        }
    }
}

fn socket() -> Result<PathBuf> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let folder = PathBuf::from(folder).join("breadweb");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    Ok(folder.join("vault.sock"))
}

/// Keep other programs, and crash reports, from reading the memory.
fn harden() -> Result<()> {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: these only change how this process is treated.
    unsafe {
        libc::umask(0o077);
        ensure!(
            libc::setrlimit(libc::RLIMIT_CORE, &none) == 0
                && libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0,
            "could not protect the memory"
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    harden()?;
    // Its own files, so that an rbw the user has is left alone.
    // SAFETY: no other thread has started yet.
    unsafe { std::env::set_var("RBW_PROFILE", "breadweb") };
    rbw::dirs::make_all()?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(run())
}

fn instance_lock(path: &std::path::Path) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    // SAFETY: the descriptor is valid for the life of this call.
    let held = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    ensure!(held, "it is already running");
    Ok(file)
}

async fn run() -> Result<()> {
    let path = socket()?;
    let _lock = instance_lock(&path.with_file_name("vault.lock"))?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    let minutes = std::env::var("BREADWEB_VAULT_MINUTES").ok();
    let minutes = minutes.and_then(|m| m.parse().ok()).unwrap_or(15.0_f64);
    let all = Arc::new(Shared {
        vault: Mutex::new(Vault::load()),
        used: Mutex::new(Instant::now()),
        patience: Duration::from_secs_f64(minutes.clamp(0.01, 1440.0) * 60.0),
    });

    let tired = all.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep((tired.patience / 10).min(Duration::from_secs(10))).await;
            if tired.used.lock().await.elapsed() > tired.patience {
                tired.vault.lock().await.lock();
            }
        }
    });
    let following = all.clone();
    tokio::spawn(async move {
        loop {
            // Without breadd, it still locks when it is not used.
            let _ = follow_screen(&following).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    let syncing = all.clone();
    tokio::spawn(async move {
        loop {
            // Not being online is normal, and so is having no account.
            if sync(&syncing).await.is_ok() {
                let _ = refresh_extras(&syncing).await;
            }
            tokio::time::sleep(SYNC_EVERY).await;
        }
    });

    loop {
        let (stream, _) = listener.accept().await?;
        let all = all.clone();
        tokio::spawn(async move {
            if let Err(error) = serve(all, stream).await {
                eprintln!("breadweb-vault: {error:#}");
            }
        });
    }
}
