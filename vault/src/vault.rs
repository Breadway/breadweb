//! The vault: what is on disk is encrypted, and the keys are only here.

use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use rbw::{
    api::TwoFactorProviderType,
    cipherstring::CipherString,
    config::Config,
    db::{Db, Entry, EntryData, Uri},
    error::Error,
    locked::{Keys, Password},
};
use serde::Serialize;
use url::Url;
use zeroize::Zeroizing;

use crate::{save::Draft, site};

pub type Secret = Zeroizing<String>;

/// What may be shown in a list. It has nothing secret in it.
#[derive(Clone, Serialize)]
pub struct Login {
    pub id: String,
    pub name: String,
    pub user: String,
    /// The first address, to show.
    pub site: String,
    pub has_code: bool,
    /// The master password is asked for each time.
    pub guarded: bool,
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

pub struct Vault {
    config: Config,
    db: Option<Db>,
    open: Option<Open>,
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
        let keys = match &entry.org_id {
            Some(id) => self.shared.get(id).context("its key is missing")?,
            None => &self.own,
        };
        let own = entry.key.as_ref().map(|key| {
            let key = CipherString::new(key)?;
            anyhow::Ok(Keys::new(key.decrypt_locked_symmetric(keys)?))
        });
        Ok((keys, own.transpose()?))
    }

    fn read(&self, entry: &Entry, text: &str) -> Result<Secret> {
        let (keys, own) = self.keys(entry)?;
        decrypt(text, keys, own.as_ref())
    }

    fn known(&self, entry: &Entry) -> Option<Result<Known>> {
        let EntryData::Login {
            username,
            totp,
            uris,
            ..
        } = &entry.data
        else {
            return None;
        };
        Some((|| {
            let (keys, own) = self.keys(entry)?;
            let read = |text: &str| decrypt(text, keys, own.as_ref()).map(|t| t.to_string());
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
                    user: match username {
                        Some(name) => read(name)?,
                        None => String::new(),
                    },
                    site: uris.first().map(|u| u.uri.clone()).unwrap_or_default(),
                    has_code: totp.as_ref().is_some_and(|t| !t.is_empty()),
                    guarded: entry.master_password_reprompt(),
                },
                uris,
            })
        })())
    }

    fn learn(&mut self, db: &Db) {
        let mut unreadable = 0;
        let mut known: Vec<Known> = db
            .entries
            .iter()
            .filter_map(|e| self.known(e))
            .filter_map(|k| k.inspect_err(|_| unreadable += 1).ok())
            .collect();
        known.sort_by_key(|k| k.login.name.to_lowercase());
        if unreadable > 0 {
            eprintln!("breadweb-vault: {unreadable} logins could not be read");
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
            config,
            db,
            open: None,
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
        // rbw reads it from the file.
        config.save()?;
        self.lock();
        self.db = None;
        self.config = config;

        let password = locked(password)?;
        let kind = code
            .map(|(kind, _)| TwoFactorProviderType::try_from(u64::from(kind)))
            .transpose()?;
        let code = code.map(|(_, code)| code.trim());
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
                let (kind, from) = usable.context(
                    "this account needs a second step that is not supported, such as a passkey",
                )?;
                return Ok(LoggedIn::Code(kind as u32, from));
            }
            Err(error) => return Err(error.into()),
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
        fetch(&mut db).await?;
        db.save(&self.config.server_name(), &email)?;
        self.open = Some(unlock_with(&db, &email, &password)?);
        self.db = Some(db);
        Ok(LoggedIn::Yes)
    }

    pub fn unlock(&mut self, password: &str) -> Result<()> {
        let db = self.db.as_ref().context("log in first")?;
        let email = self.config.email.as_deref().unwrap_or_default();
        self.open = Some(unlock_with(db, email, &locked(password)?)?);
        Ok(())
    }

    /// Forget the account and everything on disk about it.
    pub fn logout(&mut self) -> Result<()> {
        self.lock();
        self.db = None;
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
        Ok(())
    }

    fn opened(&self) -> Result<&Open> {
        self.open.as_ref().context("locked")
    }

    /// Every login, with the ones for this page first, and how many those are.
    pub fn list(&self, page: Option<&Url>) -> Result<(Vec<Login>, usize)> {
        let fits = |k: &&Known| page.is_some_and(|page| k.fits(page));
        let known = &self.opened()?.known;
        let (mut first, rest): (Vec<_>, Vec<_>) = known.iter().partition(fits);
        let count = first.len();
        first.extend(rest);
        Ok((first.into_iter().map(|k| k.login.clone()).collect(), count))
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
            let password = password.context("guarded")?;
            let email = self.config.email.as_deref().unwrap_or_default();
            unlock_with(db, email, &locked(password)?)?;
        }
        Ok((entry, known, open))
    }

    /// The name and password for a page, only if the login is for that page.
    pub fn fill(&self, id: &str, page: &Url, password: Option<&str>) -> Result<(Secret, Secret)> {
        let (entry, known, open) = self.entry(id, password)?;
        ensure!(known.fits(page), "this login is for another site");
        let EntryData::Login { password, .. } = &entry.data else {
            bail!("that is not a login");
        };
        let secret = match password {
            Some(text) => open.read(entry, text)?,
            None => Secret::default(),
        };
        Ok((Zeroizing::new(known.login.user.clone()), secret))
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

    /// One part of a login, for the user to copy.
    pub fn copy(&self, id: &str, part: &str, password: Option<&str>) -> Result<Secret> {
        let (entry, known, open) = self.entry(id, password)?;
        let EntryData::Login { password, totp, .. } = &entry.data else {
            bail!("that is not a login");
        };
        match part {
            "user" => Ok(Zeroizing::new(known.login.user.clone())),
            "password" => open.read(entry, password.as_ref().context("it has no password")?),
            "code" => code(&open.read(entry, totp.as_ref().context("it has no code")?)?),
            _ => bail!("there is no part called {part}"),
        }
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

/// The one-time code for now, from a secret or an `otpauth://` address.
fn code(saved: &str) -> Result<Secret> {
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
        assert_eq!(code("jbsw y3dp ehpk 3pxp").unwrap().len(), 6);
        let long = "otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=8&algorithm=SHA256";
        assert_eq!(code(long).unwrap().len(), 8);
        assert!(code("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=99").is_err());
        assert!(code("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&period=0").is_err());
    }
}
