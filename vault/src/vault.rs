//! The vault: what is on disk is encrypted, and the keys are only here.

use std::{
    collections::{HashMap, HashSet},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use rbw::{
    api::{KdfType, TwoFactorProviderType},
    cipherstring::CipherString,
    config::Config,
    db::{Db, Entry, EntryData, Uri},
    error::Error,
    identity::Identity,
    locked::{Keys, Password},
};
use serde::Serialize;
use serde_json::{Value, json};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    save::{Draft, Extras, ItemDraft, Trashed},
    site,
};

pub type Secret = Zeroizing<String>;

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The bytes of a credential ID as Bitwarden stores it.
pub fn credential_bytes(saved: &str) -> Option<Vec<u8>> {
    let raw = saved.strip_prefix("b64.").and_then(|t| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(t)
            .ok()
    });
    if raw.is_some() {
        return raw;
    }
    let hex: String = saved.chars().filter(|c| *c != '-').collect();
    (saved.len() == 36 && hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| {
            (0..16)
                .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok())
                .collect::<Option<Vec<u8>>>()
        })
        .flatten()
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value
        .as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))?
        .1
        .as_str()
}

/// One passkey, with only what a list needs decrypted.
#[derive(Clone, Serialize)]
pub struct PasskeyInfo {
    pub cipher_id: String,
    pub index: usize,
    pub name: String,
    pub user: String,
    pub rp_id: String,
    pub user_name: String,
    pub user_display_name: String,
    pub credential_id: String,
    pub discoverable: bool,
}

#[derive(Serialize)]
pub struct PasskeySecret {
    pub cipher_id: String,
    pub rp_id: String,
    pub credential_id: String,
    pub private_key: Secret,
    pub user_handle: String,
    pub user_name: String,
    pub user_display_name: String,
    pub counter: u32,
    pub discoverable: bool,
}

/// What the browser made for a new passkey.
pub struct PasskeyFields {
    pub credential_id: String,
    pub private_key: String,
    pub rp_id: String,
    pub rp_name: String,
    pub user_name: String,
    pub user_display_name: String,
    pub user_handle: String,
    pub counter: u32,
    pub discoverable: bool,
}

/// An encrypted passkey, ready for a login.
pub struct PasskeyDraft {
    pub server: String,
    /// The login to add it to, or none for a new one.
    pub id: Option<String>,
    /// The login's own key, as the server has it.
    pub key_check: Option<String>,
    /// The encrypted passkey.
    pub fido: Value,
    /// For a new login: its encrypted name, username and address.
    pub new_name: Option<String>,
    pub new_user: String,
    pub new_uri: String,
}

/// What may be shown in a list. It has nothing secret in it.
#[derive(Clone, Serialize)]
pub struct Login {
    pub id: String,
    pub name: String,
    pub user: String,
    /// login, card, identity, note or ssh.
    pub kind: &'static str,
    pub folder: String,
    /// The first address, to show.
    pub site: String,
    pub has_code: bool,
    /// The master password is asked for each time.
    pub guarded: bool,
    pub favourite: bool,
}

/// What is shown of an item in the trash.
#[derive(Serialize)]
pub struct Gone {
    id: String,
    name: String,
    kind: &'static str,
    /// The day it was deleted, such as 2026-12-31.
    deleted: String,
}

/// One part of an item. What is secret is only named, and copied on its own.
#[derive(Debug, PartialEq, Serialize)]
pub struct Part {
    pub id: String,
    pub label: String,
    pub value: Option<String>,
}

/// The parts of an item as they are saved: what to call them, whether they are
/// secret, and their encrypted text.
fn parts(entry: &Entry) -> Vec<(String, String, bool, &str)> {
    let mut all: Vec<(&str, &str, bool, &Option<String>)> = Vec::new();
    match &entry.data {
        EntryData::Login {
            username,
            password,
            totp,
            ..
        } => all.extend([
            ("user", "Username", false, username),
            ("password", "Password", true, password),
            ("code", "One-time code", true, totp),
        ]),
        EntryData::Card {
            cardholder_name,
            number,
            brand,
            exp_month,
            exp_year,
            code,
        } => all.extend([
            ("holder", "Name on card", false, cardholder_name),
            ("number", "Number", true, number),
            ("brand", "Brand", false, brand),
            ("month", "Expiry month", false, exp_month),
            ("year", "Expiry year", false, exp_year),
            ("cvv", "Security code", true, code),
        ]),
        EntryData::Identity {
            title,
            first_name,
            middle_name,
            last_name,
            address1,
            address2,
            address3,
            city,
            state,
            postal_code,
            country,
            phone,
            email,
            ssn,
            license_number,
            passport_number,
            username,
        } => all.extend([
            ("title", "Title", false, title),
            ("first", "First name", false, first_name),
            ("middle", "Middle name", false, middle_name),
            ("last", "Last name", false, last_name),
            ("user", "Username", false, username),
            ("email", "Email", false, email),
            ("phone", "Phone", false, phone),
            ("address1", "Address", false, address1),
            ("address2", "Address, line 2", false, address2),
            ("address3", "Address, line 3", false, address3),
            ("city", "City", false, city),
            ("state", "State", false, state),
            ("postcode", "Postcode", false, postal_code),
            ("country", "Country", false, country),
            ("ssn", "Social security number", true, ssn),
            ("license", "Licence number", true, license_number),
            ("passport", "Passport number", true, passport_number),
        ]),
        EntryData::SecureNote => {}
        EntryData::SshKey {
            private_key,
            public_key,
            fingerprint,
        } => all.extend([
            ("fingerprint", "Fingerprint", false, fingerprint),
            ("public", "Public key", false, public_key),
            ("private", "Private key", true, private_key),
        ]),
    }
    all.push(("notes", "Notes", false, &entry.notes));
    let all = all.into_iter().filter_map(|(id, label, secret, text)| {
        let text = text.as_deref().filter(|t| !t.is_empty())?;
        Some((id.to_owned(), label.to_owned(), secret, text))
    });
    // The label of a field is encrypted as well, and is read later.
    let fields = entry.fields.iter().enumerate().filter_map(|(i, field)| {
        let hidden = field.ty == Some(rbw::api::FieldType::Hidden);
        let text = field.value.as_deref().filter(|t| !t.is_empty())?;
        let label = field.name.clone().unwrap_or_default();
        Some((format!("field.{i}"), label, hidden, text))
    });
    all.chain(fields).collect()
}

/// What the server calls a part that can be changed.
fn server_name(kind: &str, part: &str) -> Option<&'static str> {
    Some(match (kind, part) {
        (_, "notes") => "notes",
        ("card", "holder") => "cardholderName",
        ("card", "number") => "number",
        ("card", "brand") => "brand",
        ("card", "month") => "expMonth",
        ("card", "year") => "expYear",
        ("card", "cvv") => "code",
        ("identity", part) => match part {
            "title" => "title",
            "first" => "firstName",
            "middle" => "middleName",
            "last" => "lastName",
            "user" => "username",
            "email" => "email",
            "phone" => "phone",
            "address1" => "address1",
            "address2" => "address2",
            "address3" => "address3",
            "city" => "city",
            "state" => "state",
            "postcode" => "postalCode",
            "country" => "country",
            "ssn" => "ssn",
            "license" => "licenseNumber",
            "passport" => "passportNumber",
            _ => return None,
        },
        _ => return None,
    })
}

struct Known {
    login: Login,
    uris: Vec<Uri>,
}

struct Open {
    own: Keys,
    shared: HashMap<String, Keys>,
    known: Vec<Known>,
}

/// How often a PIN may be wrong before the master password is needed.
const PIN_TRIES: u32 = 5;
const PIN_ROUNDS: u32 = 3;
const PIN_MEGABYTES: u32 = 64;
const PIN_LANES: u32 = 4;

/// The key of the vault, encrypted with a PIN. It is never written down: a PIN
/// is short, and anyone with the file could try them all.
struct Pin {
    salt: String,
    key: String,
    wrong: u32,
}

pub struct Vault {
    pin: Option<Pin>,
    config: Config,
    db: Option<Db>,
    open: Option<Open>,
    /// Encrypted passkeys from the last raw sync, by login.
    raw_passkeys: Option<HashMap<String, Vec<Value>>>,
    favourites: HashSet<String>,
    trash: Vec<Trashed>,
}

pub enum LoggedIn {
    Yes,
    /// A code is needed, from this kind of place.
    Code(u32, &'static str),
}

pub fn locked(password: &str) -> Result<Password> {
    ensure!(password.len() <= 1024, "that password is too long");
    let mut bytes = rbw::locked::Vec::new();
    bytes.extend(password.bytes());
    Ok(Password::new(bytes))
}

/// The address of a server, in the way that rbw wants it.
fn server(typed: &str) -> Result<Option<String>> {
    let typed = typed.trim().trim_end_matches('/');
    let full = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    if typed.is_empty() {
        return Ok(None);
    }
    let url = Url::parse(&full).context("that is not a server's address")?;
    let host = url.host_str().unwrap_or_default();
    ensure!(
        url.scheme() == "https" || matches!(host, "localhost" | "127.0.0.1"),
        "the server has to use https"
    );
    Ok(match host {
        "bitwarden.com" | "vault.bitwarden.com" => None,
        "bitwarden.eu" | "vault.bitwarden.eu" => Some("https://api.bitwarden.eu".into()),
        _ => Some(full),
    })
}

fn decrypt(text: &str, keys: &Keys, own: Option<&Keys>) -> Result<Secret> {
    let text = CipherString::new(text)?;
    // Without its signature, someone else may have changed it.
    ensure!(
        matches!(&text, CipherString::Symmetric { mac: Some(_), .. }),
        "it is not signed"
    );
    Ok(Zeroizing::new(String::from_utf8(
        text.decrypt_symmetric(keys, own)?,
    )?))
}

impl Open {
    fn keys(&self, entry: &Entry) -> Result<(&Keys, Option<Keys>)> {
        self.keys_of(entry.org_id.as_deref(), entry.key.as_deref())
    }

    fn keys_of(&self, org: Option<&str>, key: Option<&str>) -> Result<(&Keys, Option<Keys>)> {
        let keys = match org {
            Some(id) => self.shared.get(id).context("its key is missing")?,
            None => &self.own,
        };
        let own = key.map(|key| {
            let key = CipherString::new(key)?;
            anyhow::Ok(Keys::new(key.decrypt_locked_symmetric(keys)?))
        });
        Ok((keys, own.transpose()?))
    }

    fn read(&self, entry: &Entry, text: &str) -> Result<Secret> {
        let (keys, own) = self.keys(entry)?;
        decrypt(text, keys, own.as_ref())
    }

    fn known(&self, entry: &Entry) -> Result<Known> {
        let (keys, own) = self.keys(entry)?;
        let read = |text: &str| decrypt(text, keys, own.as_ref()).map(|t| t.to_string());
        let maybe = |text: &Option<String>| match text {
            Some(text) => read(text),
            None => Ok(String::new()),
        };
        let none = (&Vec::new(), &None);
        let (kind, user, (uris, totp)) = match &entry.data {
            EntryData::Login {
                username,
                totp,
                uris,
                ..
            } => ("login", maybe(username)?, (uris, totp)),
            EntryData::Card { brand, number, .. } => {
                let number = Zeroizing::new(maybe(number)?);
                let digits: Vec<char> = number.chars().filter(char::is_ascii_digit).collect();
                let end: String = digits[digits.len().saturating_sub(4)..].iter().collect();
                let brand = maybe(brand)?;
                let user = match (brand.is_empty(), digits.len() > 4) {
                    (false, true) => format!("{brand}, ends in {end}"),
                    (true, true) => format!("Ends in {end}"),
                    _ => brand,
                };
                ("card", user, none)
            }
            EntryData::Identity {
                first_name,
                last_name,
                ..
            } => {
                let user = format!("{} {}", maybe(first_name)?, maybe(last_name)?);
                ("identity", user.trim().to_owned(), none)
            }
            EntryData::SecureNote => ("note", String::new(), none),
            EntryData::SshKey { fingerprint, .. } => ("ssh", maybe(fingerprint)?, none),
        };
        // Folders belong to the user, also for what an organisation shares.
        let folder = entry.folder.as_deref().map(|f| decrypt(f, &self.own, None));
        let folder = folder.and_then(|f| f.ok()).map(|f| f.to_string());
        {
            let uris: Vec<Uri> = uris
                .iter()
                .filter_map(|u| {
                    Some(Uri {
                        uri: read(&u.uri).ok()?,
                        match_type: u.match_type,
                    })
                })
                .collect();
            Ok(Known {
                login: Login {
                    id: entry.id.clone(),
                    name: read(&entry.name)?,
                    user,
                    kind,
                    folder: folder.unwrap_or_default(),
                    site: uris.first().map(|u| u.uri.clone()).unwrap_or_default(),
                    has_code: totp.as_ref().is_some_and(|t| !t.is_empty()),
                    guarded: entry.master_password_reprompt(),
                    favourite: false,
                },
                uris,
            })
        }
    }

    fn learn(&mut self, db: &Db) {
        let mut unreadable = 0;
        let mut known: Vec<Known> = db
            .entries
            .iter()
            .map(|e| self.known(e))
            .filter_map(|k| k.inspect_err(|_| unreadable += 1).ok())
            .collect();
        known.sort_by_key(|k| k.login.name.to_lowercase());
        if unreadable > 0 {
            eprintln!("breadweb-vault: {unreadable} items could not be read");
        }
        self.known = known;
    }
}

fn unlock_with(db: &Db, email: &str, password: &Password) -> Result<Open> {
    let missing = "log in again: the saved vault is not complete";
    let (own, shared) = rbw::actions::unlock(
        email,
        password,
        db.kdf.context(missing)?,
        db.iterations.context(missing)?,
        db.memory,
        db.parallelism,
        db.protected_key.as_ref().context(missing)?,
        db.protected_private_key.as_ref().context(missing)?,
        &db.protected_org_keys,
    )?;
    let mut open = Open {
        own,
        shared,
        known: Vec::new(),
    };
    open.learn(db);
    Ok(open)
}

impl Vault {
    pub fn load() -> Self {
        let config = Config::load().unwrap_or_default();
        let db = config
            .email
            .as_ref()
            .and_then(|email| Db::load(&config.server_name(), email).ok())
            .filter(|db| !db.needs_login());
        Self {
            pin: None,
            config,
            db,
            open: None,
            raw_passkeys: None,
            favourites: HashSet::new(),
            trash: Vec::new(),
        }
    }

    pub fn state(&self) -> &'static str {
        match (&self.db, &self.open) {
            (None, _) => "new",
            (_, None) => "locked",
            _ => "open",
        }
    }

    pub fn account(&self) -> (String, String) {
        let email = self.config.email.clone().unwrap_or_default();
        (email, self.config.ui_url())
    }

    pub fn lock(&mut self) {
        self.open = None;
        self.raw_passkeys = None;
    }

    /// Where the API is, and the tokens to ask it.
    pub fn api(&self) -> Result<(String, String, String)> {
        let db = self.db.as_ref().context("log in first")?;
        let access = db.access_token.clone().context("log in first")?;
        let refresh = db.refresh_token.clone().unwrap_or_default();
        Ok((self.config.base_url(), access, refresh))
    }

    pub fn access_token(&self) -> Result<String> {
        self.db
            .as_ref()
            .and_then(|d| d.access_token.clone())
            .context("log in first")
    }

    pub fn raw_passkeys_loaded(&self) -> bool {
        self.raw_passkeys.is_some()
    }

    pub fn set_extras(&mut self, account: &(String, String), extras: Extras) {
        // It may have been another account that was asked about.
        if self.db.is_none() || self.account() != *account {
            return;
        }
        self.raw_passkeys = Some(extras.passkeys.into_iter().collect());
        self.favourites = extras.favourites.into_iter().collect();
        self.trash = extras.trash;
    }

    pub fn set_favourite(&mut self, id: &str, on: bool) {
        if on {
            self.favourites.insert(id.to_owned());
        } else {
            self.favourites.remove(id);
        }
    }

    /// What is in the trash, with what was deleted last first.
    pub fn trash(&self) -> Result<Vec<Gone>> {
        let open = self.opened()?;
        let mut all: Vec<&Trashed> = self.trash.iter().collect();
        all.sort_by(|a, b| b.deleted.cmp(&a.deleted));
        let read = |item: &Trashed| {
            let (keys, own) = open.keys_of(item.org_id.as_deref(), item.key.as_deref())?;
            anyhow::Ok(Gone {
                id: item.id.clone(),
                name: decrypt(&item.name, keys, own.as_ref())?.to_string(),
                kind: item.kind,
                deleted: item.deleted.chars().take(10).collect(),
            })
        };
        Ok(all.into_iter().filter_map(|item| read(item).ok()).collect())
    }

    /// Where an item in the trash is on the server. Nothing else may be
    /// deleted for good.
    pub fn trashed_place(&self, id: &str, purge: bool, password: Option<&str>) -> Result<String> {
        self.opened()?;
        let item = self.trash.iter().find(|item| item.id == id);
        let item = item.context("that item is not in the trash")?;
        if purge && item.guarded {
            self.prove(password)?;
        }
        Ok(format!("{}/ciphers/{id}", self.config.base_url()))
    }

    /// Check the master password, for what is protected with it.
    fn prove(&self, password: Option<&str>) -> Result<()> {
        let password = password.context("guarded")?;
        let db = self.db.as_ref().context("log in first")?;
        let email = self.config.email.as_deref().unwrap_or_default();
        unlock_with(db, email, &locked(password)?)?;
        Ok(())
    }

    pub async fn login(
        &mut self,
        address: &str,
        email: &str,
        password: &str,
        code: Option<(u32, &str)>,
    ) -> Result<LoggedIn> {
        let email = email.trim().to_lowercase();
        ensure!(email.contains('@'), "that is not an email address");
        let config = Config {
            email: Some(email.clone()),
            base_url: server(address)?,
            ..Config::default()
        };
        let password = locked(password)?;
        let kind = code
            .map(|(kind, _)| TwoFactorProviderType::try_from(u64::from(kind)))
            .transpose()?;
        let code = code.map(|(_, code)| code.trim());
        // rbw reads the server and email from this file. Keep the old account
        // working on every failure, and only switch on success.
        let previous = Config::load().ok();
        let restore = || {
            if let Some(old) = &previous {
                let _ = old.save();
            }
        };
        config.save()?;
        let answer = rbw::actions::login(&email, password.clone(), code, kind).await;
        let (access, refresh, kdf, iterations, memory, parallelism, key) = match answer {
            Ok(all) => all,
            Err(Error::TwoFactorRequired { providers, .. }) => {
                let known = [
                    (
                        TwoFactorProviderType::Authenticator,
                        "your authenticator app",
                    ),
                    (TwoFactorProviderType::Email, "the email you were sent"),
                    (TwoFactorProviderType::Yubikey, "your YubiKey"),
                ];
                let usable = known.into_iter().find(|(k, _)| providers.contains(k));
                let Some((kind, from)) = usable else {
                    restore();
                    anyhow::bail!(
                        "this account needs a second step that is not supported, such as a passkey"
                    );
                };
                self.config = config;
                return Ok(LoggedIn::Code(kind as u32, from));
            }
            Err(error) => {
                restore();
                return Err(error.into());
            }
        };
        let mut db = Db {
            access_token: Some(access),
            refresh_token: Some(refresh),
            kdf: Some(kdf),
            iterations: Some(iterations),
            memory,
            parallelism,
            protected_key: Some(key),
            ..Db::default()
        };
        if let Err(error) = fetch(&mut db).await {
            restore();
            return Err(error);
        }
        if let Err(error) = db.save(&config.server_name(), &email) {
            restore();
            return Err(error.into());
        }
        let open = match unlock_with(&db, &email, &password) {
            Ok(open) => open,
            Err(error) => {
                restore();
                return Err(error);
            }
        };
        self.lock();
        self.db = None;
        self.config = config;
        self.open = Some(open);
        self.db = Some(db);
        self.raw_passkeys = None;
        self.pin = None;
        self.favourites.clear();
        self.trash.clear();
        Ok(LoggedIn::Yes)
    }

    pub fn unlock(&mut self, password: &str) -> Result<()> {
        let db = self.db.as_ref().context("log in first")?;
        let email = self.config.email.as_deref().unwrap_or_default();
        self.open = Some(unlock_with(db, email, &locked(password)?)?);
        Ok(())
    }

    pub fn has_pin(&self) -> bool {
        self.pin.is_some()
    }

    /// Let a PIN open the vault, until this program ends. Without one, only
    /// the master password does.
    pub fn set_pin(&mut self, pin: Option<&str>) -> Result<()> {
        let open = self.opened()?;
        let Some(pin) = pin else {
            self.pin = None;
            return Ok(());
        };
        ensure!(
            pin.chars().count() >= 4,
            "a PIN needs at least 4 characters"
        );
        let salt = salt();
        let with = Identity::new(
            &salt,
            &locked(pin)?,
            KdfType::Argon2id,
            PIN_ROUNDS,
            Some(PIN_MEGABYTES),
            Some(PIN_LANES),
        )?;
        let mut key = Zeroizing::new(open.own.enc_key().to_vec());
        key.extend_from_slice(open.own.mac_key());
        let key = CipherString::encrypt_symmetric(&with.keys, &key)?.to_string();
        self.pin = Some(Pin {
            salt,
            key,
            wrong: 0,
        });
        Ok(())
    }

    pub fn unlock_with_pin(&mut self, typed: &str) -> Result<()> {
        let db = self.db.as_ref().context("log in first")?;
        let pin = self.pin.as_mut().context("there is no PIN")?;
        let missing = "log in again: the saved vault is not complete";
        let answer = rbw::actions::unlock(
            &pin.salt,
            &locked(typed)?,
            KdfType::Argon2id,
            PIN_ROUNDS,
            Some(PIN_MEGABYTES),
            Some(PIN_LANES),
            &pin.key,
            db.protected_private_key.as_ref().context(missing)?,
            &db.protected_org_keys,
        );
        let (own, shared) = match answer {
            Ok(keys) => keys,
            Err(Error::IncorrectPassword { .. }) => {
                pin.wrong += 1;
                let left = PIN_TRIES.saturating_sub(pin.wrong);
                if left == 0 {
                    self.pin = None;
                    bail!("that PIN was wrong too often, so use the master password");
                }
                let tries = if left == 1 { "try" } else { "tries" };
                bail!("that PIN is wrong, with {left} {tries} left");
            }
            Err(error) => {
                // The account got another key since.
                self.pin = None;
                return Err(error.into());
            }
        };
        pin.wrong = 0;
        let mut open = Open {
            own,
            shared,
            known: Vec::new(),
        };
        open.learn(db);
        self.open = Some(open);
        Ok(())
    }

    /// Forget the account and everything on disk about it.
    pub fn logout(&mut self) -> Result<()> {
        self.lock();
        self.pin = None;
        self.db = None;
        self.favourites.clear();
        self.trash.clear();
        if let Some(email) = &self.config.email {
            Db::remove(&self.config.server_name(), email)?;
        }
        Ok(())
    }

    /// What a sync needs, so that the vault can be used while it runs.
    pub fn tokens(&self) -> Option<(String, String)> {
        let db = self.db.as_ref()?;
        Some((db.access_token.clone()?, db.refresh_token.clone()?))
    }

    pub fn take(&mut self, tokens: &(String, String), fresh: Fresh) -> Result<()> {
        // It may have been another account that was asked about.
        if self.tokens().as_ref() != Some(tokens) {
            return Ok(());
        }
        let Some(db) = &mut self.db else {
            return Ok(());
        };
        fresh.put(db);
        let email = self.config.email.as_deref().unwrap_or_default();
        db.save(&self.config.server_name(), email)?;
        if let Some(open) = &mut self.open {
            open.learn(db);
        }
        // The passkeys will be fetched again when they are needed.
        self.raw_passkeys = None;
        Ok(())
    }

    fn opened(&self) -> Result<&Open> {
        self.open.as_ref().context("locked")
    }

    /// Every login, with the ones for this page first, and how many those are.
    /// Favourites come next.
    pub fn list(&self, page: Option<&Url>) -> Result<(Vec<Login>, usize)> {
        let fits = |k: &&Known| page.is_some_and(|page| k.fits(page));
        let known = &self.opened()?.known;
        let (mut first, rest): (Vec<_>, Vec<_>) = known.iter().partition(fits);
        let count = first.len();
        let liked = |k: &Known| self.favourites.contains(&k.login.id);
        let (favourites, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(|k| liked(k));
        first.extend(favourites);
        first.extend(rest);
        let show = |k: &Known| Login {
            favourite: liked(k),
            ..k.login.clone()
        };
        Ok((first.into_iter().map(show).collect(), count))
    }

    /// Find a login that may be read. Guarded ones need the master password.
    fn entry(&self, id: &str, password: Option<&str>) -> Result<(&Entry, &Known, &Open)> {
        let open = self.opened()?;
        let known = open.known.iter().find(|k| k.login.id == id);
        let known = known.context("that login is gone")?;
        let db = self.db.as_ref().context("log in first")?;
        let entry = db.entries.iter().find(|e| e.id == id);
        let entry = entry.context("that login is gone")?;
        if known.login.guarded {
            self.prove(password)?;
        }
        Ok((entry, known, open))
    }

    /// The name, password and one-time code for a page, only if the login is
    /// for that page.
    pub fn fill(
        &self,
        id: &str,
        page: &Url,
        password: Option<&str>,
    ) -> Result<(Secret, Secret, Secret)> {
        let (entry, known, open) = self.entry(id, password)?;
        ensure!(known.fits(page), "this login is for another site");
        let EntryData::Login { password, totp, .. } = &entry.data else {
            bail!("that is not a login");
        };
        // A code that cannot be read is no reason to keep the password back.
        let code = totp.as_ref().filter(|t| !t.is_empty());
        let code = code.and_then(|t| code_now(&open.read(entry, t).ok()?).ok());
        let secret = match password {
            Some(text) => open.read(entry, text)?,
            None => Secret::default(),
        };
        let user = Zeroizing::new(known.login.user.clone());
        Ok((user, secret, code.unwrap_or_default()))
    }

    /// What could be saved after a form was sent with these: nothing, a new
    /// login, or a new password for the one that is returned.
    pub fn check(&self, page: &Url, user: &str, secret: &str) -> Result<(bool, Option<Login>)> {
        let open = self.opened()?;
        let db = self.db.as_ref().context("log in first")?;
        let fitting: Vec<&Known> = open.known.iter().filter(|k| k.fits(page)).collect();
        let password = |known: &Known| {
            let entry = db.entries.iter().find(|e| e.id == known.login.id)?;
            let EntryData::Login { password, .. } = &entry.data else {
                return None;
            };
            open.read(entry, password.as_ref()?).ok()
        };
        let same = |k: &&&Known| k.login.user.eq_ignore_ascii_case(user.trim());
        let found = match fitting.iter().find(same) {
            Some(known) => Some(*known),
            // A form without a name, such as to change the password.
            None if user.is_empty() => {
                if fitting
                    .iter()
                    .any(|k| password(k).is_some_and(|p| *p == secret))
                {
                    return Ok((false, None));
                }
                match fitting.as_slice() {
                    [only] => Some(*only),
                    _ => return Ok((false, None)),
                }
            }
            None => None,
        };
        Ok(match found {
            Some(known) if password(known).is_some_and(|p| *p == secret) => (false, None),
            Some(known) => (true, Some(known.login.clone())),
            None => (true, None),
        })
    }

    /// Passkeys of logins that fit this relying party.
    pub fn list_passkeys(&self, rp_id: &str) -> Result<Vec<PasskeyInfo>> {
        let open = self.opened()?;
        let db = self.db.as_ref().context("log in first")?;
        let raw = self
            .raw_passkeys
            .as_ref()
            .context("the passkeys are not loaded")?;
        let wanted = rp_id.to_lowercase();
        let mut found = Vec::new();
        for (id, credentials) in raw {
            let Some(entry) = db.entries.iter().find(|e| e.id == *id) else {
                continue;
            };
            let Some(login) = open
                .known
                .iter()
                .find(|k| k.login.id == *id)
                .map(|k| &k.login)
            else {
                continue;
            };
            for (index, raw) in credentials.iter().enumerate() {
                let read = |name: &str| -> Option<String> {
                    let text = field(raw, name)?;
                    open.read(entry, text).ok().map(|s| s.to_string())
                };
                let Some(rp) = read("rpId") else {
                    continue;
                };
                if !rp.eq_ignore_ascii_case(&wanted) {
                    continue;
                }
                let Some(saved) = read("credentialId") else {
                    continue;
                };
                let Some(bytes) = credential_bytes(&saved) else {
                    continue;
                };
                let user_name = read("userName").unwrap_or_default();
                let user_display_name = read("userDisplayName").unwrap_or_default();
                found.push(PasskeyInfo {
                    cipher_id: id.clone(),
                    index,
                    name: login.name.clone(),
                    user: if login.user.is_empty() {
                        user_name.clone()
                    } else {
                        login.user.clone()
                    },
                    rp_id: rp,
                    user_name,
                    user_display_name,
                    credential_id: b64url(&bytes),
                    discoverable: read("discoverable").is_some_and(|d| d == "true"),
                });
            }
        }
        found.sort_by_cached_key(|a| a.name.to_lowercase());
        Ok(found)
    }

    /// The secret parts of one passkey, to answer a page with.
    pub fn passkey(&self, id: &str, index: usize, password: Option<&str>) -> Result<PasskeySecret> {
        let (entry, _known, open) = self.entry(id, password)?;
        let raw = self
            .raw_passkeys
            .as_ref()
            .and_then(|all| all.get(id))
            .and_then(|list| list.get(index))
            .context("that passkey is gone")?;
        let read = |name: &str| -> Result<Secret> {
            let text = field(raw, name).with_context(|| format!("the passkey has no {name}"))?;
            open.read(entry, text)
        };
        let algorithm = read("keyAlgorithm")?;
        let curve = read("keyCurve")?;
        ensure!(
            algorithm.as_str() == "ECDSA" && curve.as_str() == "P-256",
            "only P-256 passkeys can be used here"
        );
        let saved = read("credentialId")?;
        let bytes = credential_bytes(&saved).context("its credential ID is not valid")?;
        let key = read("keyValue")?;
        ensure!(
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(key.as_bytes())
                .is_ok(),
            "its key is not valid"
        );
        let handle = read("userHandle").unwrap_or_default();
        let counter = read("counter")
            .ok()
            .and_then(|c| c.parse::<u32>().ok())
            .unwrap_or(0);
        let user_name = read("userName").unwrap_or_default();
        let user_display_name = read("userDisplayName").unwrap_or_default();
        Ok(PasskeySecret {
            cipher_id: id.to_owned(),
            rp_id: read("rpId")?.to_string(),
            credential_id: b64url(&bytes),
            private_key: key,
            user_handle: handle.to_string(),
            user_name: user_name.to_string(),
            user_display_name: user_display_name.to_string(),
            counter,
            discoverable: read("discoverable").is_ok_and(|d| d.as_str() == "true"),
        })
    }

    /// The new sign count of a passkey, encrypted for its login.
    pub fn passkey_counter(
        &self,
        id: &str,
        index: usize,
        counter: u32,
        password: Option<&str>,
    ) -> Result<(String, Option<String>, String)> {
        let entry = self.entry(id, password)?.0;
        let raw = self
            .raw_passkeys
            .as_ref()
            .and_then(|all| all.get(id))
            .and_then(|list| list.get(index))
            .context("that passkey is gone")?;
        let _ = raw;
        let open = self.opened()?;
        let (base, own) = open.keys(entry)?;
        let keys = own.as_ref().unwrap_or(base);
        let sealed =
            CipherString::encrypt_symmetric(keys, counter.to_string().as_bytes())?.to_string();
        Ok((self.config.base_url(), entry.key.clone(), sealed))
    }

    pub fn set_raw_counter(&mut self, id: &str, index: usize, sealed: &str) {
        if let Some(raw) = self
            .raw_passkeys
            .as_mut()
            .and_then(|all| all.get_mut(id))
            .and_then(|list| list.get_mut(index))
            .and_then(Value::as_object_mut)
        {
            if let Some(key) = raw
                .keys()
                .find(|k| k.eq_ignore_ascii_case("counter"))
                .cloned()
            {
                raw.insert(key, Value::String(sealed.to_owned()));
            } else {
                raw.insert("counter".into(), Value::String(sealed.to_owned()));
            }
        }
    }

    /// A new passkey, encrypted for the login it goes into.
    pub fn passkey_draft(
        &self,
        id: Option<&str>,
        name: &str,
        page: &Url,
        made: &PasskeyFields,
        password: Option<&str>,
    ) -> Result<PasskeyDraft> {
        ensure!(
            matches!(page.scheme(), "http" | "https"),
            "a passkey needs a web page"
        );
        let entry = id.map(|id| self.entry(id, password)).transpose()?;
        let key_check = entry.as_ref().and_then(|(entry, ..)| entry.key.clone());
        let open = self.opened()?;
        let (base, own) = match &entry {
            Some((entry, ..)) => {
                let (keys, own) = open.keys(entry)?;
                (keys, own)
            }
            None => (&open.own, None),
        };
        let keys = own.as_ref().unwrap_or(base);
        let seal = |text: &str| -> Result<String> {
            Ok(CipherString::encrypt_symmetric(keys, text.as_bytes())?.to_string())
        };
        let created = humantime::format_rfc3339_millis(SystemTime::now()).to_string();
        let fido = json!({
            "credentialId": seal(&format!("b64.{}", made.credential_id))?,
            "keyType": seal("public-key")?,
            "keyAlgorithm": seal("ECDSA")?,
            "keyCurve": seal("P-256")?,
            "keyValue": seal(&made.private_key)?,
            "rpId": seal(&made.rp_id)?,
            "userHandle": seal(&made.user_handle)?,
            "userName": seal(&made.user_name)?,
            "counter": seal(&made.counter.to_string())?,
            "rpName": seal(&made.rp_name)?,
            "userDisplayName": seal(&made.user_display_name)?,
            "discoverable": seal(if made.discoverable { "true" } else { "false" })?,
            "creationDate": created,
        });
        let host = page.host_str().unwrap_or_default();
        let display = if name.trim().is_empty() {
            host
        } else {
            name.trim()
        };
        let origin = page.origin().ascii_serialization();
        Ok(PasskeyDraft {
            server: self.config.base_url(),
            id: id.map(str::to_owned),
            key_check,
            fido,
            new_name: Some(seal(display)?),
            new_user: seal(&made.user_name)?,
            new_uri: seal(&origin)?,
        })
    }

    /// A login to save, already encrypted.
    pub fn draft(
        &self,
        id: Option<&str>,
        name: &str,
        user: &str,
        secret: Option<&str>,
        page: Option<&Url>,
        password: Option<&str>,
    ) -> Result<Draft> {
        ensure!(!name.trim().is_empty(), "it needs a name");
        let open = self.opened()?;
        let entry = id.map(|id| self.entry(id, password)).transpose()?;
        let entry = entry.map(|(entry, ..)| entry);
        let (keys, own) = match entry {
            Some(entry) => open.keys(entry)?,
            None => (&open.own, None),
        };
        let keys = own.as_ref().unwrap_or(keys);
        let seal = |text: &str| {
            let sealed = CipherString::encrypt_symmetric(keys, text.as_bytes())?;
            anyhow::Ok(sealed.to_string())
        };
        let page = page.filter(|p| matches!(p.scheme(), "http" | "https"));
        Ok(Draft {
            server: self.config.base_url(),
            id: id.map(str::to_owned),
            key: entry.and_then(|e| e.key.clone()),
            name: seal(name.trim())?,
            user: seal(user.trim())?,
            secret: secret.map(seal).transpose()?,
            site: page
                .map(|p| seal(&p.origin().ascii_serialization()))
                .transpose()?,
        })
    }

    /// An item that is not a login, to save. An empty part is taken away.
    pub fn item_draft(
        &self,
        id: Option<&str>,
        kind: &str,
        name: &str,
        parts: &HashMap<String, Secret>,
        password: Option<&str>,
    ) -> Result<ItemDraft> {
        ensure!(!name.trim().is_empty(), "it needs a name");
        let open = self.opened()?;
        let found = id.map(|id| self.entry(id, password)).transpose()?;
        let kinds = ["card", "identity", "note", "ssh"];
        let kind = kinds.into_iter().find(|k| *k == kind);
        let kind = kind.context("there is no such kind of item")?;
        if let Some((_, known, _)) = found {
            ensure!(known.login.kind == kind, "it is another kind of item");
        }
        let entry = found.map(|(entry, ..)| entry);
        let (keys, own) = match entry {
            Some(entry) => open.keys(entry)?,
            None => (&open.own, None),
        };
        let keys = own.as_ref().unwrap_or(keys);
        let seal = |text: &str| {
            let sealed = CipherString::encrypt_symmetric(keys, text.as_bytes())?;
            anyhow::Ok(sealed.to_string())
        };
        let parts = parts.iter().map(|(part, text)| {
            let name = server_name(kind, part);
            let name = name.with_context(|| format!("{part} cannot be changed"))?;
            let text = (!text.is_empty()).then(|| seal(text)).transpose()?;
            anyhow::Ok((name, text))
        });
        Ok(ItemDraft {
            all: format!("{}/ciphers", self.config.base_url()),
            id: id.map(str::to_owned),
            key: entry.and_then(|e| e.key.clone()),
            kind,
            name: seal(name.trim())?,
            parts: parts.collect::<Result<_>>()?,
        })
    }

    /// A whole card or identity, for a page that the user chose it for.
    pub fn fill_item(
        &self,
        id: &str,
        page: &Url,
        password: Option<&str>,
    ) -> Result<(&'static str, HashMap<String, Secret>)> {
        let here = matches!(page.host_str(), Some("localhost" | "127.0.0.1"));
        ensure!(page.scheme() == "https" || here, "this page is not secure");
        let (entry, known, open) = self.entry(id, password)?;
        let kind = known.login.kind;
        ensure!(
            matches!(kind, "card" | "identity"),
            "only cards and identities are filled this way"
        );
        let all = parts(entry).into_iter();
        let all = all.filter(|(id, ..)| server_name(kind, id).is_some() && id != "notes");
        let all = all.map(|(id, _, _, text)| Ok((id, open.read(entry, text)?)));
        Ok((kind, all.collect::<Result<_>>()?))
    }

    /// One part of a login, for the user to copy.
    pub fn copy(&self, id: &str, part: &str, password: Option<&str>) -> Result<Secret> {
        let (entry, known, open) = self.entry(id, password)?;
        if part == "user" && known.login.kind == "login" {
            return Ok(Zeroizing::new(known.login.user.clone()));
        }
        let all = parts(entry);
        let found = all.iter().find(|(id, ..)| id == part);
        let (.., text) = found.with_context(|| format!("it has no {part}"))?;
        let text = open.read(entry, text)?;
        if part == "code" {
            code_now(&text)
        } else {
            Ok(text)
        }
    }

    /// Everything about an item, without its secrets.
    pub fn view(&self, id: &str, password: Option<&str>) -> Result<Vec<Part>> {
        let (entry, _, open) = self.entry(id, password)?;
        let mut all = Vec::new();
        for (id, label, secret, text) in parts(entry) {
            let label = if id.starts_with("field.") && !label.is_empty() {
                open.read(entry, &label)?.to_string()
            } else {
                label
            };
            let value = (!secret).then(|| open.read(entry, text)).transpose()?;
            all.push(Part {
                id,
                label,
                value: value.map(|v| v.to_string()),
            });
        }
        Ok(all)
    }

    /// Where an item is, for what does not show or change what is in it.
    pub fn listed_place(&self, id: &str) -> Result<String> {
        let mut known = self.opened()?.known.iter();
        ensure!(known.any(|k| k.login.id == id), "that login is gone");
        Ok(format!("{}/ciphers/{id}", self.config.base_url()))
    }

    /// Where an item is on the server, once it may be changed.
    pub fn place(&self, id: &str, password: Option<&str>) -> Result<String> {
        self.entry(id, password)?;
        Ok(format!("{}/ciphers/{id}", self.config.base_url()))
    }
}

impl Known {
    fn fits(&self, page: &Url) -> bool {
        self.uris
            .iter()
            .any(|u| site::matches(&u.uri, u.match_type, page))
    }
}

/// What the server sent.
pub struct Fresh {
    access: Option<String>,
    key: String,
    private: String,
    shared: HashMap<String, String>,
    entries: Vec<Entry>,
}

impl Fresh {
    fn put(self, db: &mut Db) {
        if self.access.is_some() {
            db.access_token = self.access;
        }
        db.protected_key = Some(self.key);
        db.protected_private_key = Some(self.private);
        db.protected_org_keys = self.shared;
        db.entries = self.entries;
    }
}

pub async fn ask(access: &str, refresh: &str) -> Result<Fresh> {
    let (access, (key, private, shared, entries)) = rbw::actions::sync(access, refresh).await?;
    Ok(Fresh {
        access,
        key,
        private,
        shared,
        entries,
    })
}

async fn fetch(db: &mut Db) -> Result<()> {
    let access = db.access_token.clone().unwrap_or_default();
    let refresh = db.refresh_token.clone().unwrap_or_default();
    ask(&access, &refresh).await?.put(db);
    Ok(())
}

/// Something that is new each time.
fn salt() -> String {
    rbw::pwgen::pwgen(rbw::pwgen::Type::NoSymbols, 32).to_lowercase()
}

/// The one-time code for now, from a secret or an `otpauth://` address.
fn code_now(saved: &str) -> Result<Secret> {
    use totp_rs::{Algorithm, Secret as Key, TOTP};
    let (mut key, mut digits, mut step) = (saved.to_owned(), 6, 30);
    let mut kind = Algorithm::SHA1;
    if saved.starts_with("otpauth://") {
        let url = Url::parse(saved)?;
        key = String::new();
        for (name, value) in url.query_pairs() {
            match &*name {
                "secret" => key = value.into_owned(),
                "digits" => digits = value.parse()?,
                "period" => step = value.parse()?,
                "algorithm" => {
                    kind = match value.to_uppercase().as_str() {
                        "SHA1" => Algorithm::SHA1,
                        "SHA256" => Algorithm::SHA256,
                        "SHA512" => Algorithm::SHA512,
                        _ => bail!("this kind of code is not supported"),
                    }
                }
                _ => {}
            }
        }
    }
    ensure!(
        (6..=8).contains(&digits) && step > 0,
        "this code is not valid"
    );
    let key: String = key
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .collect();
    let key = Key::Encoded(key.to_uppercase());
    let bytes = key.to_bytes().ok().context("this code is not valid")?;
    let totp = TOTP::new_unchecked(kind, digits, 1, step, bytes);
    Ok(Zeroizing::new(totp.generate_current()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_need_https() {
        assert_eq!(server("").unwrap(), None);
        assert_eq!(server("https://vault.bitwarden.com/").unwrap(), None);
        let own = server("vault.example.com/").unwrap();
        assert_eq!(own.as_deref(), Some("https://vault.example.com"));
        assert!(server("http://vault.example.com").is_err());
        assert!(server("http://localhost:8000").is_ok());
    }

    #[test]
    fn codes_come_from_secrets_and_addresses() {
        assert_eq!(code_now("jbsw y3dp ehpk 3pxp").unwrap().len(), 6);
        let long = "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=8&algorithm=SHA256";
        assert_eq!(code_now(long).unwrap().len(), 8);
        assert!(code_now("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=99").is_err());
        assert!(code_now("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&period=0").is_err());
    }
}
