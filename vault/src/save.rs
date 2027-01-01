//! Saves logins on the server. rbw can do this too, but it drops what it does
//! not know about, such as passkeys.

use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use rbw::pwgen::{Type, pwgen};
use reqwest::{Client, RequestBuilder, StatusCode, redirect::Policy};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use crate::vault::Secret;

/// What a change sends back. The rest of an answer is only for reading.
const KEPT: [&str; 12] = [
    "type",
    "organizationId",
    "folderId",
    "favorite",
    "reprompt",
    "key",
    "name",
    "notes",
    "fields",
    "passwordHistory",
    "login",
    "archivedDate",
];
/// How many old passwords Bitwarden keeps.
const HISTORY: usize = 5;

/// The access token names the user in its `sub` claim. Vaultwarden 1.37 wants
/// that id in `encryptedFor` on every cipher it is told to write; 1.38 still
/// checks it when it is there.
fn user_id(token: &str) -> Result<String> {
    let payload = token
        .split('.')
        .nth(1)
        .context("the server's token is not a JWT")?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .context("the server's token is not a JWT")?;
    let claims: Value =
        serde_json::from_slice(&bytes).context("the server's token is not a JWT")?;
    claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .context("the server's token does not name the user")
}

/// Says which user a cipher body is encrypted for.
fn for_user(mut body: Value, user: &str) -> Value {
    body["encryptedFor"] = Value::String(user.to_owned());
    body
}

/// A login on its way to the server. All of its texts are encrypted.
pub struct Draft {
    pub server: String,
    pub id: Option<String>,
    /// The login's own key, if it has one.
    pub key: Option<String>,
    pub name: String,
    pub user: String,
    pub secret: Option<String>,
    pub site: Option<String>,
}

impl Draft {
    pub async fn send(self, token: &str) -> Result<()> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        let all = format!("{}/ciphers", self.server);
        let user = user_id(token)?;
        let Some(id) = &self.id else {
            ask(client.post(all).json(&for_user(self.fresh(), &user)), token).await?;
            return Ok(());
        };
        let one = format!("{all}/{id}");
        let now = ask(client.get(&one), token).await?;
        let changed = for_user(self.change(now)?, &user);
        ask(client.put(one).json(&changed), token).await?;
        Ok(())
    }

    fn fresh(&self) -> Value {
        let sites: Vec<Value> = self
            .site
            .iter()
            .map(|site| json!({ "uri": site, "match": null }))
            .collect();
        json!({
            "type": 1,
            "name": self.name,
            "notes": null,
            "favorite": false,
            "reprompt": 0,
            "login": {
                "username": self.user,
                "password": self.secret,
                "totp": null,
                "uris": sites,
            },
        })
    }

    fn change(&self, mut now: Value) -> Result<Value> {
        // Otherwise nothing could read the new texts.
        ensure!(
            now["key"].as_str() == self.key.as_deref(),
            "it was changed somewhere else, so try again"
        );
        ensure!(now["login"].is_object(), "that is not a login");
        let mut all = Map::new();
        for name in KEPT {
            if let Some(value) = now.get_mut(name) {
                all.insert(name.into(), value.take());
            }
        }
        all.insert("lastKnownRevisionDate".into(), now["revisionDate"].take());
        all.insert("name".into(), self.name.as_str().into());
        let mut all = Value::Object(all);
        let login = &mut all["login"];
        if let Some(login) = login.as_object_mut() {
            // An old copy of the first address.
            login.remove("uri");
        }
        login["username"] = self.user.as_str().into();
        if let Some(secret) = &self.secret {
            let time = humantime::format_rfc3339_millis(SystemTime::now()).to_string();
            let old = login["password"].take();
            login["password"] = secret.as_str().into();
            login["passwordRevisionDate"] = time.as_str().into();
            if old.is_string() {
                let mut history = vec![json!({ "password": old, "lastUsedDate": time })];
                if let Some(older) = all["passwordHistory"].as_array_mut() {
                    history.append(older);
                }
                history.truncate(HISTORY);
                all["passwordHistory"] = history.into();
            }
        }
        Ok(all)
    }
}

async fn ask(request: RequestBuilder, token: &str) -> Result<Value> {
    let answer = request
        .bearer_auth(token)
        .header("Bitwarden-Client-Name", "cli")
        .header("Bitwarden-Client-Version", "2026.10.0")
        .header("Device-Type", "8")
        .send()
        .await
        .context("the server did not answer")?;
    match answer.status() {
        status if status.is_success() => Ok(answer.json().await?),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => bail!("you may not change this login"),
        status => bail!("the server did not save it ({status})"),
    }
}

/// A card, identity, note or key on its way to the server, already encrypted.
pub struct ItemDraft {
    /// Where all items are.
    pub all: String,
    pub id: Option<String>,
    pub key: Option<String>,
    pub kind: &'static str,
    pub name: String,
    /// What changes, by the name that the server has for it. `notes` belongs to
    /// the item itself.
    pub parts: Vec<(&'static str, Option<String>)>,
}

impl ItemDraft {
    pub async fn send(self, token: &str) -> Result<()> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        let user = user_id(token)?;
        match &self.id {
            None => {
                let body = for_user(self.fresh()?, &user);
                ask(client.post(&self.all).json(&body), token).await?
            }
            Some(id) => {
                let one = format!("{}/{id}", self.all);
                let now = ask(client.get(&one), token).await?;
                let changed = for_user(self.change(now)?, &user);
                ask(client.put(one).json(&changed), token).await?
            }
        };
        Ok(())
    }

    /// Its number, and the name of its own part of an item.
    fn place(&self) -> Result<(u8, &'static str)> {
        Ok(match self.kind {
            "note" => (2, "secureNote"),
            "card" => (3, "card"),
            "identity" => (4, "identity"),
            "ssh" => (5, "sshKey"),
            _ => bail!("that kind of item is saved in another way"),
        })
    }

    fn put(&self, item: &mut Value, place: &str) {
        item["name"] = self.name.as_str().into();
        for (name, text) in &self.parts {
            let text = Value::from(text.clone());
            if *name == "notes" {
                item["notes"] = text;
            } else {
                item[place][*name] = text;
            }
        }
    }

    fn fresh(&self) -> Result<Value> {
        let (number, place) = self.place()?;
        ensure!(self.kind != "ssh", "SSH keys cannot be made here");
        let mut item = json!({ "type": number, "notes": null, "favorite": false, "reprompt": 0 });
        item[place] = if self.kind == "note" {
            json!({ "type": 0 })
        } else {
            json!({})
        };
        self.put(&mut item, place);
        Ok(item)
    }

    fn change(&self, mut now: Value) -> Result<Value> {
        let (_, place) = self.place()?;
        ensure!(
            now["key"].as_str() == self.key.as_deref(),
            "it was changed somewhere else, so try again"
        );
        ensure!(now[place].is_object(), "it is another kind of item");
        let mut item = Map::new();
        for name in KEPT.into_iter().filter(|n| *n != "login").chain([place]) {
            if let Some(value) = now.get_mut(name) {
                item.insert(name.into(), value.take());
            }
        }
        item.insert("lastKnownRevisionDate".into(), now["revisionDate"].take());
        let mut item = Value::Object(item);
        self.put(&mut item, place);
        Ok(item)
    }
}

/// What can be done with a whole item.
#[derive(Clone, Copy)]
pub enum Act {
    /// Bitwarden keeps it in the trash for 30 days.
    Trash,
    Restore,
    /// Delete it for good.
    Purge,
    Favourite(bool),
}

pub async fn act(place: &str, act: Act, token: &str) -> Result<()> {
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let request = match act {
        Act::Trash => client.put(format!("{place}/delete")),
        Act::Restore => client.put(format!("{place}/restore")),
        Act::Purge => client.delete(place),
        Act::Favourite(on) => {
            // The folder is set along with it, so it has to be the newest one.
            let now = ask(client.get(place), token).await?;
            let body = json!({ "folderId": now["folderId"], "favorite": on });
            client.put(format!("{place}/partial")).json(&body)
        }
    };
    let answer = request
        .bearer_auth(token)
        .header("Bitwarden-Client-Name", "cli")
        .header("Bitwarden-Client-Version", "2026.10.0")
        .header("Device-Type", "8")
        .send()
        .await
        .context("the server did not answer")?;
    let status = answer.status();
    ensure!(status.is_success(), "the server refused it ({status})");
    Ok(())
}

/// What a new password is made of.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    /// Three groups, which most sites take and which can be typed over.
    #[default]
    Groups,
    /// Letters, digits and symbols.
    Symbols,
    /// Words, which can be remembered.
    Words,
    /// Only digits.
    Pin,
}

pub fn generate(style: Style, length: Option<usize>) -> Secret {
    let has = |text: &str, kind: fn(&char) -> bool| text.chars().any(|c| kind(&c));
    let mixed = |text: &str| {
        has(text, char::is_ascii_digit)
            && has(text, char::is_ascii_lowercase)
            && has(text, char::is_ascii_uppercase)
    };
    loop {
        match style {
            Style::Words => {
                let words = Zeroizing::new(pwgen(Type::Diceware, length.unwrap_or(5).clamp(3, 12)));
                return Zeroizing::new(words.replace(' ', "-"));
            }
            Style::Pin => {
                return Zeroizing::new(pwgen(Type::Numbers, length.unwrap_or(6).clamp(4, 64)));
            }
            Style::Symbols => {
                let length = length.unwrap_or(20).clamp(8, 128);
                let text = Zeroizing::new(pwgen(Type::AllChars, length));
                if mixed(&text) && has(&text, char::is_ascii_punctuation) {
                    return text;
                }
            }
            Style::Groups => {
                let text = Zeroizing::new(pwgen(Type::NoSymbols, 18));
                if mixed(&text) {
                    let (a, b, c) = (&text[..6], &text[6..12], &text[12..]);
                    return Zeroizing::new(format!("{a}-{b}-{c}"));
                }
            }
        }
    }
}

fn find<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}

impl Draft {
    /// Adds an encrypted passkey to a login, or makes a login that is only
    /// a passkey.
    #[allow(
        clippy::too_many_arguments,
        reason = "the vault request supplies these fields separately"
    )]
    pub async fn send_passkey(
        server: &str,
        id: Option<&str>,
        key_check: Option<&str>,
        fido: &Value,
        new_name: &str,
        new_user: &str,
        new_uri: &str,
        token: &str,
    ) -> Result<()> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        let all = format!("{server}/ciphers");
        let user = user_id(token)?;
        if let Some(id) = id {
            let one = format!("{all}/{id}");
            let mut now = ask(client.get(&one), token).await?;
            ensure!(
                now["key"].as_str() == key_check,
                "it was changed somewhere else, so try again"
            );
            ensure!(now["login"].is_object(), "that is not a login");
            let mut changed = Map::new();
            for name in KEPT {
                if let Some(value) = now.get_mut(name) {
                    changed.insert(name.into(), value.take());
                }
            }
            changed.insert("lastKnownRevisionDate".into(), now["revisionDate"].take());
            changed.insert("encryptedFor".into(), Value::String(user));
            let mut login = changed["login"].clone();
            let Some(login) = login.as_object_mut() else {
                bail!("that is not a login");
            };
            login.remove("uri");
            let mut creds = login
                .get("fido2Credentials")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            creds.push(fido.clone());
            login.insert("fido2Credentials".into(), creds.into());
            changed.insert("login".into(), login.clone().into());
            ask(client.put(one).json(&Value::Object(changed)), token).await?;
        } else {
            let body = json!({
                "type": 1,
                "folderId": null,
                "organizationId": null,
                "encryptedFor": user,
                "name": new_name,
                "notes": null,
                "favorite": false,
                "reprompt": 0,
                "login": {
                    "username": new_user,
                    "password": null,
                    "totp": null,
                    "uris": [{ "uri": new_uri, "match": null }],
                    "fido2Credentials": [fido],
                },
            });
            ask(client.post(all).json(&body), token).await?;
        }
        Ok(())
    }
}

impl Draft {
    pub async fn send_counter(
        server: &str,
        id: &str,
        key_check: Option<&str>,
        index: usize,
        sealed: &str,
        token: &str,
    ) -> Result<()> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        let one = format!("{server}/ciphers/{id}");
        let user = user_id(token)?;
        let mut now = ask(client.get(&one), token).await?;
        ensure!(
            now["key"].as_str() == key_check,
            "it was changed somewhere else, so try again"
        );
        let mut changed = Map::new();
        for name in KEPT {
            if let Some(value) = now.get_mut(name) {
                changed.insert(name.into(), value.take());
            }
        }
        changed.insert("lastKnownRevisionDate".into(), now["revisionDate"].take());
        changed.insert("encryptedFor".into(), Value::String(user));
        let Some(login) = changed.get_mut("login").and_then(Value::as_object_mut) else {
            bail!("that is not a login");
        };
        let Some(creds) = login
            .get_mut("fido2Credentials")
            .and_then(Value::as_array_mut)
        else {
            bail!("that login has no passkey");
        };
        let Some(cred) = creds.get_mut(index).and_then(Value::as_object_mut) else {
            bail!("that passkey is gone");
        };
        let key = cred
            .keys()
            .find(|k| k.eq_ignore_ascii_case("counter"))
            .cloned()
            .unwrap_or_else(|| "counter".into());
        cred.insert(key, Value::String(sealed.to_owned()));
        ask(client.put(one).json(&Value::Object(changed)), token).await?;
        Ok(())
    }
}

/// An item in the trash, still encrypted.
pub struct Trashed {
    pub id: String,
    pub name: String,
    pub key: Option<String>,
    pub org_id: Option<String>,
    pub kind: &'static str,
    pub deleted: String,
    pub guarded: bool,
}

/// What rbw leaves out of a sync.
#[derive(Default)]
pub struct Extras {
    /// Encrypted passkeys, for every login that has one.
    pub passkeys: Vec<(String, Vec<Value>)>,
    pub favourites: Vec<String>,
    pub trash: Vec<Trashed>,
}

pub enum Synced {
    Done(Extras),
    Unauthorized,
}

pub async fn fetch_extras(server: &str, token: &str) -> Result<Synced> {
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let res = client
        .get(format!("{server}/sync"))
        .bearer_auth(token)
        .header("Bitwarden-Client-Name", "cli")
        .header("Bitwarden-Client-Version", "2026.10.0")
        .header("Device-Type", "8")
        .send()
        .await
        .context("the server did not answer")?;
    match res.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => return Ok(Synced::Unauthorized),
        status => bail!("the server did not sync ({status})"),
    }
    let body: Value = res.json().await?;
    let mut ciphers = body["ciphers"].as_array().cloned().unwrap_or_default();
    ciphers.append(&mut body["Ciphers"].as_array().cloned().unwrap_or_default());
    Ok(Synced::Done(extras(&ciphers)))
}

fn extras(ciphers: &[Value]) -> Extras {
    let mut all = Extras::default();
    for cipher in ciphers {
        let text = |name| find(cipher, name).and_then(Value::as_str);
        let Some(id) = text("id") else { continue };
        if let Some(deleted) = text("deletedDate") {
            let kind = match find(cipher, "type").and_then(Value::as_u64) {
                Some(1) => "login",
                Some(2) => "note",
                Some(3) => "card",
                Some(4) => "identity",
                Some(5) => "ssh",
                _ => continue,
            };
            all.trash.push(Trashed {
                id: id.into(),
                name: text("name").unwrap_or_default().into(),
                key: text("key").map(str::to_owned),
                org_id: text("organizationId").map(str::to_owned),
                kind,
                deleted: deleted.into(),
                guarded: find(cipher, "reprompt").is_some_and(|r| r.as_u64() != Some(0)),
            });
            continue;
        }
        if find(cipher, "favorite").is_some_and(|f| f == true) {
            all.favourites.push(id.into());
        }
        let login = find(cipher, "login");
        let creds = login.and_then(|l| find(l, "fido2Credentials"));
        if let Some(creds) = creds.and_then(Value::as_array).filter(|c| !c.is_empty()) {
            all.passkeys.push((id.into(), creds.clone()));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_a_card_keeps_the_rest_of_it() {
        let draft = ItemDraft {
            all: String::new(),
            id: Some("1".into()),
            key: None,
            kind: "card",
            name: "n".into(),
            parts: vec![("brand", None), ("notes", Some("x".into()))],
        };
        let now = json!({
            "type": 3, "key": null, "name": "old", "notes": null, "fields": [1],
            "card": { "brand": "b", "number": "c", "new": "d" }, "revisionDate": "r",
        });
        let item = draft.change(now).unwrap();
        assert_eq!(
            item["card"],
            json!({ "brand": null, "number": "c", "new": "d" })
        );
        assert_eq!(item["fields"], json!([1]));
        assert_eq!((&item["name"], &item["notes"]), (&json!("n"), &json!("x")));
        assert!(draft.change(json!({ "key": null, "card": null })).is_err());
        assert!(draft.change(json!({ "key": "k", "card": {} })).is_err());
    }

    #[test]
    fn what_rbw_leaves_out_is_found() {
        let all = extras(&[
            json!({ "id": "a", "type": 1, "favorite": true, "deletedDate": null,
                "login": { "fido2Credentials": [1] } }),
            json!({ "id": "b", "type": 3, "favorite": true, "deletedDate": "then", "reprompt": 1 }),
            json!({ "id": "c", "type": 1, "favorite": false, "login": { "fido2Credentials": [] } }),
        ]);
        assert_eq!(all.favourites, ["a"]);
        assert!(all.passkeys.len() == 1 && all.passkeys[0].0 == "a");
        assert!(all.trash.len() == 1 && all.trash[0].id == "b" && all.trash[0].guarded);
    }

    #[test]
    fn new_passwords_have_their_style() {
        assert_eq!(generate(Style::Groups, None).len(), 20);
        let hard = generate(Style::Symbols, Some(24));
        assert!(hard.len() == 24 && hard.chars().any(|c| c.is_ascii_punctuation()));
        assert_eq!(generate(Style::Symbols, Some(1)).len(), 8);
        assert!(generate(Style::Words, Some(4)).matches('-').count() >= 3);
        let pin = generate(Style::Pin, None);
        assert!(pin.len() == 6 && pin.chars().all(|c| c.is_ascii_digit()));
    }

    fn draft(secret: Option<&str>) -> Draft {
        Draft {
            server: String::new(),
            id: Some("1".into()),
            key: Some("k".into()),
            name: "new name".into(),
            user: "new user".into(),
            secret: secret.map(str::to_owned),
            site: None,
        }
    }

    fn saved() -> Value {
        json!({
            "type": 1, "key": "k", "name": "n", "reprompt": 1, "revisionDate": "then",
            "attachments": [], "passwordHistory": null, "fields": [{ "name": "f" }],
            "login": {
                "username": "u", "password": "old", "totp": "t", "uri": "a",
                "uris": [{ "uri": "a" }], "fido2Credentials": [{ "keyValue": "pass" }],
            },
        })
    }

    #[test]
    fn a_change_keeps_the_rest() {
        let all = draft(Some("new")).change(saved()).unwrap();
        assert_eq!(all["login"]["password"], "new");
        assert_eq!(all["login"]["username"], "new user");
        assert_eq!(all["login"]["totp"], "t");
        assert_eq!(all["login"]["fido2Credentials"][0]["keyValue"], "pass");
        assert_eq!(all["passwordHistory"][0]["password"], "old");
        assert_eq!(all["lastKnownRevisionDate"], "then");
        assert_eq!(
            (&all["reprompt"], &all["fields"][0]["name"]),
            (&json!(1), &json!("f"))
        );
        assert!(all.get("attachments").is_none());

        let all = draft(None).change(saved()).unwrap();
        assert_eq!(all["login"]["password"], "old");
        assert!(all["passwordHistory"].is_null());

        let mut other = saved();
        other["key"] = "another".into();
        assert!(draft(None).change(other).is_err());
    }

    #[test]
    fn made_up_passwords_have_every_kind() {
        let one = generate(Style::Groups, None);
        assert_eq!(one.len(), 20);
        assert!(one.chars().any(|c| c.is_ascii_digit()));
        assert!(one.chars().any(|c| c.is_ascii_uppercase()));
        assert_ne!(*one, *generate(Style::Groups, None));
    }

    #[test]
    fn a_saved_cipher_names_the_user_it_is_for() {
        use base64::Engine as _;
        let id = "0dfc4a8e-6d5a-4b7e-9d3c-1a2b3c4d5e6f";
        let token = format!(
            "eyJhbGciOiJSUzI1NiJ9.{}.sig",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(json!({ "sub": id, "email": "a@b.c" }).to_string())
        );
        assert_eq!(user_id(&token).unwrap(), id);

        let body = for_user(json!({ "type": 1, "name": "n" }), id);
        assert_eq!(body["encryptedFor"], json!(id));
        assert_eq!(body["type"], json!(1));
        assert_eq!(body["name"], json!("n"));

        assert!(user_id("not a token").is_err());
        let missing = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(json!({ "email": "a@b.c" }).to_string());
        assert!(user_id(&format!("h.{missing}.s")).is_err());
    }

    async fn read_request(stream: &mut tokio::net::TcpStream) -> (String, Value) {
        use tokio::io::AsyncReadExt;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = stream.read(&mut chunk).await.unwrap();
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
            let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&raw[..end]);
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if raw.len() >= end + 4 + length {
                let body = if length == 0 {
                    Value::Null
                } else {
                    serde_json::from_slice(&raw[end + 4..end + 4 + length]).unwrap()
                };
                return (head.to_string(), body);
            }
        }
        panic!("the request ended early");
    }

    async fn answer(stream: &mut tokio::net::TcpStream, body: &str) {
        use tokio::io::AsyncWriteExt;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
    }

    fn user_token(id: &str) -> String {
        let claims = json!({ "sub": id }).to_string();
        format!(
            "h.{}.s",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims)
        )
    }

    #[tokio::test]
    async fn creating_a_login_sends_the_user_it_is_for() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let id = "0dfc4a8e-6d5a-4b7e-9d3c-1a2b3c4d5e6f";
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (head, body) = read_request(&mut stream).await;
            answer(&mut stream, "{}").await;
            (head, body)
        });
        let draft = Draft {
            server: format!("http://{address}"),
            id: None,
            key: None,
            name: "name".into(),
            user: "user".into(),
            secret: Some("secret".into()),
            site: Some("site".into()),
        };
        draft.send(&user_token(id)).await.unwrap();
        let (head, body) = server.await.unwrap();
        assert!(head.starts_with("POST /ciphers "), "{head}");
        assert_eq!(body["encryptedFor"], json!(id));
        assert_eq!(body["type"], json!(1));
    }

    #[tokio::test]
    async fn changing_a_login_sends_the_user_it_is_for() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let id = "0dfc4a8e-6d5a-4b7e-9d3c-1a2b3c4d5e6f";
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (get, _) = read_request(&mut stream).await;
            answer(
                &mut stream,
                r#"{"type":1,"key":null,"login":{},"revisionDate":"r"}"#,
            )
            .await;
            let (mut stream, _) = listener.accept().await.unwrap();
            let (put, body) = read_request(&mut stream).await;
            answer(&mut stream, "{}").await;
            (get, put, body)
        });
        let draft = Draft {
            server: format!("http://{address}"),
            id: Some("one".into()),
            key: None,
            name: "name".into(),
            user: "user".into(),
            secret: Some("secret".into()),
            site: Some("site".into()),
        };
        draft.send(&user_token(id)).await.unwrap();
        let (get, put, body) = server.await.unwrap();
        assert!(get.starts_with("GET /ciphers/one "), "{get}");
        assert!(put.starts_with("PUT /ciphers/one "), "{put}");
        assert_eq!(body["encryptedFor"], json!(id));
    }
}
