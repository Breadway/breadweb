//! Refuse to open a profile whose saved logins are protected by the system
//! keyring when that key cannot be read.
//!
//! Chromium writes cookies and saved passwords encrypted with a user key kept
//! in the Secret Service keyring (`v11` values). When no keyring service is
//! reachable it falls back to its built-in key (`v10`) and cannot decrypt the
//! `v11` rows, which it then drops. Check the profile first, before CEF opens
//! it, and leave every profile file untouched.

use std::collections::BTreeMap;
use std::fs;
use std::future::poll_fn;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes::Aes128;
use anyhow::{Context, Result, anyhow};
use ashpd::zbus::export::futures_core::Stream;
use ashpd::zbus::{
    Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    message::Type as MessageType,
};
use cbc::Decryptor;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use pbkdf2::pbkdf2_hmac;
use rusqlite::{Connection as Sqlite, OpenFlags};
use sha1::Sha1;
use sha2::{Digest, Sha256};

const SECRET_SERVICE: &str = "org.freedesktop.secrets";
const SECRET_PATH: &str = "/org/freedesktop/secrets";
const SECRET_SCHEMA: &str = "chrome_libsecret_os_crypt_password_v2";
const KEYRING_WAIT: Duration = Duration::from_secs(10);
const PROMPT_WAIT: Duration = Duration::from_secs(20);

/// Why the profile must not be opened.
#[derive(Debug, Clone, Copy)]
enum MissingKey {
    Service,
    Locked,
    UnlockRefused,
    Key,
}

struct V11Cookie {
    host_key: String,
    encrypted: Vec<u8>,
}

struct ProfileKeys {
    version: i64,
    cookies: Vec<V11Cookie>,
    logins: Vec<Vec<u8>>,
}

enum Attempt {
    Secret(Vec<u8>),
    NoKey,
    Locked,
    UnlockRefused,
    Unavailable,
    Fatal,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Check whether `profile` can be opened without losing saved logins.
///
/// `args` are the command line arguments passed to breadweb, used to notice
/// an explicit fallback password store.
pub fn ensure_profile_opens(profile: &Path, args: &[String]) -> Result<()> {
    if !profile.is_dir() {
        return Ok(());
    }
    if another_instance_runs(profile) {
        // Hand off to the running instance, which already has the profile and
        // its key open.
        return Ok(());
    }
    let keys = read_profile_keys(profile).map_err(|error| {
        anyhow!(
            "Could not safely check this profile's saved logins: {error:#}. Opening it could \
             erase them, so the profile was left unchanged. Fix or remove the damaged profile \
             database and try again."
        )
    })?;
    let Some(keys) = keys else {
        // New profile, or one that has only ever used the fallback key.
        return Ok(());
    };

    if let Some(store) = explicit_store(args)
        && store != "gnome-libsecret"
    {
        return Err(anyhow!(
            "This profile has saved logins locked with the system keyring, but breadweb was \
                 started with a different password store ({store}). Opening it would erase \
                 those saved logins, so the profile was left unchanged. Start breadweb normally \
                 to use the keyring."
        ));
    }

    let secret = match resolve_secret(&keys) {
        Ok(secret) => secret,
        Err(reason) => return Err(refusal_message(profile, reason)),
    };
    let key = derive_key(&secret);
    if key_matches(&keys, &key) {
        return Ok(());
    }
    Err(refusal_message(profile, MissingKey::Key))
}

fn explicit_store(args: &[String]) -> Option<String> {
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--password-store=") {
            return Some(value.to_string());
        }
        if arg == "--password-store" {
            return iter.peek().map(|value| (*value).clone());
        }
    }
    None
}

/// A running breadweb on this profile will receive the launch through CEF's
/// single-instance hand-off and already holds the profile safely.
fn another_instance_runs(profile: &Path) -> bool {
    let Ok(target) = fs::read_link(profile.join("SingletonLock")) else {
        return false;
    };
    let link = target.to_string_lossy();
    let Some((host, pid)) = link.rsplit_once('-') else {
        return false;
    };
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    let hostname = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    if !hostname.trim().is_empty() && host != hostname.trim() {
        return false;
    }
    let exe = format!("/proc/{pid}/exe");
    let Ok(path) = fs::read_link(exe) else {
        return false;
    };
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("breadweb"))
}

fn refusal_message(profile: &Path, reason: MissingKey) -> anyhow::Error {
    let cause = match reason {
        MissingKey::Service => {
            "no system keyring service could be reached. This can happen at the start of a \
             session before the keyring is ready, or in a desktop without a keyring (such as an \
             agent desktop)."
        }
        MissingKey::Locked => "the system keyring is locked. Unlock it and start breadweb again.",
        MissingKey::UnlockRefused => {
            "the system keyring did not allow the key to be unlocked. Unlock it and start \
             breadweb again."
        }
        MissingKey::Key => {
            "the system keyring does not hold the key this profile's saved logins were written \
             with; the key is missing or belongs to a different keyring."
        }
    };
    anyhow!(
        "breadweb did not open this profile ({}). Its saved logins are locked with the system \
         keyring, and {} Opening the profile now would erase those saved logins, so every profile \
         file was left unchanged.",
        profile.display(),
        cause
    )
}

/// Tell the user on stderr, and also send a desktop notification when one is
/// available, so a launch from the desktop is not silent.
pub fn tell_user(message: &str) {
    eprintln!("\n{message}\n");
    let summary = "breadweb did not open this profile";
    let body = message;
    let _ = ashpd::zbus::block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            let connection = Connection::session().await?;
            let hints = BTreeMap::<&str, Variant<'_>>::new();
            connection
                .call_method(
                    Some("org.freedesktop.Notifications"),
                    "/org/freedesktop/Notifications",
                    Some("org.freedesktop.Notifications"),
                    "Notify",
                    &(
                        "breadweb",
                        0u32,
                        "",
                        summary,
                        body,
                        &[] as &[&str],
                        &hints,
                        0i32,
                    ),
                )
                .await?;
            Ok::<(), ashpd::zbus::Error>(())
        })
        .await
    });
}

fn read_profile_keys(profile: &Path) -> Result<Option<ProfileKeys>> {
    let mut roots = vec![profile.to_path_buf()];
    let entries = fs::read_dir(profile)
        .with_context(|| format!("could not read the profile folder {}", profile.display()))?;
    for entry in entries {
        let entry = entry
            .with_context(|| format!("could not read the profile folder {}", profile.display()))?;
        let name = entry.file_name();
        let is_space = name.to_str().is_some_and(|name| name.starts_with("space-"));
        let is_dir = entry
            .file_type()
            .with_context(|| format!("could not read the profile folder {}", profile.display()))?
            .is_dir();
        if is_space && is_dir {
            roots.push(entry.path());
        }
    }
    let mut sources = Vec::new();
    let cookie_files = [
        "Cookies",
        "Network/Cookies",
        "Default/Cookies",
        "Default/Network/Cookies",
    ];
    let login_files = ["Login Data", "Default/Login Data"];
    for root in &roots {
        for name in cookie_files {
            sources.push((
                "cookies",
                root.join(name),
                "SELECT host_key, encrypted_value FROM cookies",
            ));
        }
        for name in login_files {
            sources.push((
                "logins",
                root.join(name),
                "SELECT password_value FROM logins",
            ));
        }
    }
    let mut version = 0i64;
    let mut cookies = Vec::new();
    let mut logins = Vec::new();
    for (index, (kind, source, query)) in sources.iter().enumerate() {
        if !source.is_file() {
            continue;
        }
        let copy = copy_database(source, index).with_context(|| {
            format!("could not check the profile database {}", source.display())
        })?;
        let db = Sqlite::open_with_flags(copy.0.join("db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| {
                format!("could not check the profile database {}", source.display())
            })?;
        if *kind == "cookies" && has_table(&db, "meta", source)? {
            let v = db.query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| {
                row.get::<_, String>(0)
            });
            match v {
                Ok(v) => {
                    version = v.parse().with_context(|| {
                        format!(
                            "could not understand the profile database version in {}",
                            source.display()
                        )
                    })?;
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("could not check the profile database {}", source.display())
                    });
                }
            }
        }
        if !has_table(
            &db,
            if *kind == "cookies" {
                "cookies"
            } else {
                "logins"
            },
            source,
        )? {
            continue;
        }
        let mut statement = db.prepare(query).with_context(|| {
            format!("could not check the profile database {}", source.display())
        })?;
        let mut rows = statement.query([]).with_context(|| {
            format!("could not check the profile database {}", source.display())
        })?;
        while let Some(row) = rows
            .next()
            .with_context(|| format!("could not check the profile database {}", source.display()))?
        {
            if *kind == "cookies" {
                let host: String = row.get(0).with_context(|| {
                    format!("could not check the profile database {}", source.display())
                })?;
                let encrypted: Vec<u8> = row
                    .get::<_, Option<Vec<u8>>>(1)
                    .with_context(|| {
                        format!("could not check the profile database {}", source.display())
                    })?
                    .unwrap_or_default();
                if encrypted.starts_with(b"v11") {
                    cookies.push(V11Cookie {
                        host_key: host,
                        encrypted,
                    });
                }
            } else {
                let encrypted: Vec<u8> = row
                    .get::<_, Option<Vec<u8>>>(0)
                    .with_context(|| {
                        format!("could not check the profile database {}", source.display())
                    })?
                    .unwrap_or_default();
                if encrypted.starts_with(b"v11") {
                    logins.push(encrypted);
                }
            }
        }
    }
    if cookies.is_empty() && logins.is_empty() {
        return Ok(None);
    }
    Ok(Some(ProfileKeys {
        version,
        cookies,
        logins,
    }))
}

fn has_table(db: &Sqlite, table: &str, source: &Path) -> Result<bool> {
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .with_context(|| format!("could not check the profile database {}", source.display()))?;
    Ok(count > 0)
}

fn copy_database(source: &Path, index: usize) -> Result<TempDir> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut directory = None;
    for attempt in 0..100u32 {
        let candidate = std::env::temp_dir().join(format!(
            "breadweb-keyguard-{}-{stamp}-{index}-{attempt}",
            std::process::id()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => {
                directory = Some(TempDir(candidate));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    let directory = directory.ok_or_else(|| anyhow!("could not make a temporary folder"))?;
    let dest = directory.0.join("db");
    fs::copy(source, &dest)?;
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Cookies");
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = source.with_file_name(format!("{name}{suffix}"));
        if sidecar.is_file() {
            fs::copy(&sidecar, directory.0.join(format!("db{suffix}")))?;
        }
    }
    Ok(directory)
}

fn derive_key(secret: &[u8]) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2_hmac::<Sha1>(secret, b"saltysalt", 1, &mut key);
    key
}

fn decrypt_v11(encrypted: &[u8], key: &[u8; 16]) -> Option<Vec<u8>> {
    let ciphertext = encrypted.strip_prefix(b"v11")?;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return None;
    }
    let mut buffer = ciphertext.to_vec();
    let iv = [b' '; 16];
    let decryptor = Decryptor::<Aes128>::new_from_slices(key, &iv).ok()?;
    decryptor
        .decrypt_padded_mut::<Pkcs7>(&mut buffer)
        .ok()
        .map(|plain| plain.to_vec())
}

fn key_matches(keys: &ProfileKeys, key: &[u8; 16]) -> bool {
    for cookie in &keys.cookies {
        let Some(plain) = decrypt_v11(&cookie.encrypted, key) else {
            continue;
        };
        let digest = Sha256::digest(cookie.host_key.as_bytes());
        if plain.len() >= 32 && plain[..32] == digest[..] {
            return true;
        }
        if keys.version > 0 && keys.version < 24 && std::str::from_utf8(&plain).is_ok() {
            return true;
        }
    }
    for login in &keys.logins {
        let Some(plain) = decrypt_v11(login, key) else {
            continue;
        };
        if let Ok(password) = std::str::from_utf8(&plain)
            && !password.contains('\0')
        {
            return true;
        }
    }
    false
}

fn resolve_secret(keys: &ProfileKeys) -> std::result::Result<Vec<u8>, MissingKey> {
    let deadline = Instant::now() + KEYRING_WAIT;
    ashpd::zbus::block_on(async {
        loop {
            let state = match lookup_once(keys).await {
                Attempt::Secret(secret) => return Ok(secret),
                Attempt::Locked => return Err(MissingKey::Locked),
                Attempt::UnlockRefused => return Err(MissingKey::UnlockRefused),
                Attempt::NoKey => MissingKey::Key,
                Attempt::Unavailable => MissingKey::Service,
                Attempt::Fatal => return Err(MissingKey::Key),
            };
            if Instant::now() >= deadline {
                return Err(state);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
}

async fn lookup_once(keys: &ProfileKeys) -> Attempt {
    let connection = match Connection::session().await {
        Ok(connection) => connection,
        Err(_) => return Attempt::Unavailable,
    };
    let reply = match connection
        .call_method(
            Some(SECRET_SERVICE),
            SECRET_PATH,
            Some("org.freedesktop.Secret.Service"),
            "OpenSession",
            &("plain", Variant::from("")),
        )
        .await
    {
        Ok(reply) => reply,
        Err(_) => return Attempt::Unavailable,
    };
    let body = reply.body();
    let session: (OwnedVariant, OwnedObjectPath) = match body.deserialize() {
        Ok(session) => session,
        Err(_) => return Attempt::Fatal,
    };
    let session_path = session.1;

    let collections = match get_property::<Vec<OwnedObjectPath>>(
        &connection,
        SECRET_PATH,
        "org.freedesktop.Secret.Service",
        "Collections",
    )
    .await
    {
        Ok(collections) => collections,
        Err(error) => return classify_error(error),
    };

    for collection in collections {
        let collection_locked = get_property::<bool>(
            &connection,
            collection.as_str(),
            "org.freedesktop.Secret.Collection",
            "Locked",
        )
        .await
        .unwrap_or(false);
        let items = match get_property::<Vec<OwnedObjectPath>>(
            &connection,
            collection.as_str(),
            "org.freedesktop.Secret.Collection",
            "Items",
        )
        .await
        {
            Ok(items) => items,
            Err(_) => continue,
        };
        for item in items {
            let attributes = match get_property::<BTreeMap<String, String>>(
                &connection,
                item.as_str(),
                "org.freedesktop.Secret.Item",
                "Attributes",
            )
            .await
            {
                Ok(attributes) => attributes,
                Err(_) => continue,
            };
            if !is_chromium_key(&attributes) {
                continue;
            }
            let item_locked = get_property::<bool>(
                &connection,
                item.as_str(),
                "org.freedesktop.Secret.Item",
                "Locked",
            )
            .await
            .unwrap_or(collection_locked);
            if collection_locked || item_locked {
                let unlock_target = if collection_locked {
                    collection.clone()
                } else {
                    item.clone()
                };
                match unlock_item(&connection, &unlock_target).await {
                    UnlockResult::Unlocked => {}
                    UnlockResult::Locked => return Attempt::Locked,
                    UnlockResult::Refused => return Attempt::UnlockRefused,
                    UnlockResult::Unavailable => return Attempt::Unavailable,
                }
                let still_locked = get_property::<bool>(
                    &connection,
                    item.as_str(),
                    "org.freedesktop.Secret.Item",
                    "Locked",
                )
                .await
                .unwrap_or(collection_locked);
                if still_locked {
                    return Attempt::Locked;
                }
            }
            match secret_for_item(&connection, &item, &session_path).await {
                Ok(secret) => {
                    if key_matches(keys, &derive_key(&secret)) {
                        return Attempt::Secret(secret);
                    }
                    // Another application can share the Chromium keyring
                    // schema with a different key; keep looking for ours.
                }
                Err(error) => return classify_error(error),
            }
        }
    }
    Attempt::NoKey
}

fn classify_error(error: ashpd::zbus::Error) -> Attempt {
    let text = error.to_string();
    if text.contains("ServiceUnknown")
        || text.contains("NameHasNoOwner")
        || text.contains("UnknownObject")
        || text.contains("NoServer")
        || text.contains("Connection")
    {
        Attempt::Unavailable
    } else {
        Attempt::Fatal
    }
}

fn is_chromium_key(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("xdg:schema")
        .is_some_and(|schema| schema == SECRET_SCHEMA)
        || attributes
            .get("application")
            .is_some_and(|app| app == "chromium" || app == "chrome")
            && attributes.get("xdg:schema").is_none()
}

async fn get_property<T>(
    connection: &Connection,
    path: &str,
    interface: &str,
    property: &str,
) -> std::result::Result<T, ashpd::zbus::Error>
where
    T: TryFrom<OwnedVariant, Error = ashpd::zbus::Error>,
{
    let reply = connection
        .call_method(
            Some(SECRET_SERVICE),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, property),
        )
        .await?;
    let body = reply.body();
    let value: OwnedVariant = body.deserialize()?;
    T::try_from(value)
}

enum UnlockResult {
    Unlocked,
    Locked,
    Refused,
    Unavailable,
}

async fn unlock_item(connection: &Connection, target: &OwnedObjectPath) -> UnlockResult {
    let targets = vec![target.clone()];
    let reply = match connection
        .call_method(
            Some(SECRET_SERVICE),
            SECRET_PATH,
            Some("org.freedesktop.Secret.Service"),
            "Unlock",
            &targets,
        )
        .await
    {
        Ok(reply) => reply,
        Err(_) => return UnlockResult::Unavailable,
    };
    let body = reply.body();
    let unlocked: (Vec<OwnedObjectPath>, OwnedObjectPath) = match body.deserialize() {
        Ok(value) => value,
        Err(_) => return UnlockResult::Unavailable,
    };
    if !unlocked.0.is_empty() {
        return UnlockResult::Unlocked;
    }
    let prompt = unlocked.1;
    if prompt.as_str() == "/" {
        return UnlockResult::Locked;
    }
    let prompt_path = prompt.as_str().to_string();
    let rule = match MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface("org.freedesktop.Secret.Prompt")
        .member("Completed")
        .path(prompt_path.as_str())
        .build()
    {
        Ok(rule) => rule,
        Err(_) => return UnlockResult::Unavailable,
    };
    let mut stream = match MessageStream::for_match_rule(rule, connection, None).await {
        Ok(stream) => stream,
        Err(_) => return UnlockResult::Unavailable,
    };
    if connection
        .call_method(
            Some(SECRET_SERVICE),
            prompt_path.as_str(),
            Some("org.freedesktop.Secret.Prompt"),
            "Prompt",
            &(),
        )
        .await
        .is_err()
    {
        return UnlockResult::Refused;
    }
    let next = tokio::time::timeout(
        PROMPT_WAIT,
        poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)),
    )
    .await;
    let message = match next {
        Ok(Some(Ok(message))) => message,
        _ => return UnlockResult::Locked,
    };
    let body = message.body();
    let completed: (bool, OwnedVariant) = match body.deserialize() {
        Ok(value) => value,
        Err(_) => return UnlockResult::Refused,
    };
    if completed.0 {
        return UnlockResult::Refused;
    }
    let paths: Vec<OwnedObjectPath> = match completed.1.try_into() {
        Ok(paths) => paths,
        Err(_) => return UnlockResult::Refused,
    };
    if paths.is_empty() {
        UnlockResult::Locked
    } else {
        UnlockResult::Unlocked
    }
}

async fn secret_for_item(
    connection: &Connection,
    item: &OwnedObjectPath,
    session: &OwnedObjectPath,
) -> std::result::Result<Vec<u8>, ashpd::zbus::Error> {
    let reply = connection
        .call_method(
            Some(SECRET_SERVICE),
            item.as_str(),
            Some("org.freedesktop.Secret.Item"),
            "GetSecret",
            &session,
        )
        .await?;
    let body = reply.body();
    let (_, _, value, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) = body.deserialize()?;
    Ok(value)
}
