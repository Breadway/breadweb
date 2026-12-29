//! Passkeys: asks the user, lends the vault's passkey to Chromium's virtual
//! authenticator, and keeps new ones in the vault.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, VecModel, platform::Key};

use crate::{
    LoginItem, MainWindow, Passkey, fields::PasskeyMsg, passkeys, passwords::Passwords, vault,
    web::Page,
};

#[derive(Clone)]
struct Target {
    id: Option<String>,
    name: String,
    user: String,
}

#[derive(Clone)]
struct CreateSpec {
    rp_id: String,
    rp_name: String,
    user_name: String,
    user_display_name: String,
    user_handle: String,
    target: Option<Target>,
}

#[derive(Clone)]
struct GetSpec {
    rp_id: String,
    allow: Vec<String>,
    choices: Vec<Choice>,
    chosen: Option<(String, usize)>,
}

#[derive(Clone)]
struct Choice {
    cipher_id: String,
    index: usize,
    name: String,
    user: String,
    site: String,
}

#[derive(Clone)]
enum Spec {
    Create(CreateSpec),
    Get(GetSpec),
}

struct Active {
    page: Rc<Page>,
    id: String,
    serial: u64,
    spec: Spec,
    auth_id: Option<String>,
    replied_go: bool,
    done_ok: Option<bool>,
    saved: bool,
    asserted: Option<Value>,
}

fn remove_authenticator(page: &Page, id: &str) {
    page.devtools_call(
        "WebAuthn.removeVirtualAuthenticator",
        json!({ "authenticatorId": id }),
        |_| {},
    );
    page.devtools_call("WebAuthn.disable", json!({}), |_| {});
}

pub struct PasskeyFlow {
    window: slint::Weak<MainWindow>,
    passwords: Rc<Passwords>,
    active: RefCell<Option<Active>>,
    rows: Rc<VecModel<LoginItem>>,
    /// Whether a DevTools call is waiting for its answer, per active request.
    serial: Cell<u64>,
}

impl PasskeyFlow {
    pub fn new(window: &MainWindow, passwords: &Rc<Passwords>) -> Rc<Self> {
        let flow = Rc::new(Self {
            window: window.as_weak(),
            passwords: passwords.clone(),
            active: RefCell::default(),
            rows: Rc::default(),
            serial: Cell::new(0),
        });
        let ui = window.global::<Passkey>();
        ui.set_choices(flow.rows.clone().into());
        let weak = Rc::downgrade(&flow);
        ui.on_accepted(move || {
            if let Some(flow) = weak.upgrade() {
                flow.accepted();
            }
        });
        let weak = Rc::downgrade(&flow);
        ui.on_chosen(move |i| {
            if let Some(flow) = weak.upgrade() {
                flow.chosen(i as usize);
            }
        });
        let weak = Rc::downgrade(&flow);
        ui.on_cancelled(move || {
            if let Some(flow) = weak.upgrade() {
                flow.cancelled();
            }
        });
        flow
    }

    fn ui<T>(&self, use_it: impl FnOnce(Passkey) -> T) -> Option<T> {
        Some(use_it(self.window.upgrade()?.global::<Passkey>()))
    }

    pub fn is_open(&self) -> bool {
        self.ui(|ui| ui.get_open()).unwrap_or(false)
    }

    fn show(&self, mode: &str, title: &str, text: &str) {
        self.ui(|ui| {
            ui.set_mode(mode.into());
            ui.set_title(title.into());
            ui.set_text(text.into());
            ui.set_error("".into());
            ui.set_open(true);
        });
    }

    fn close_ui(&self) {
        self.ui(|ui| {
            ui.set_open(false);
            ui.set_choices(slint::ModelRc::new(slint::VecModel::<LoginItem>::default()));
        });
    }

    fn cleanup(&self, active: &Active) {
        if let Some(auth) = &active.auth_id {
            remove_authenticator(&active.page, auth);
        }
    }

    fn current(&self, serial: u64) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|active| active.serial == serial)
    }

    fn finish(&self) {
        if let Some(active) = self.active.borrow_mut().take() {
            self.cleanup(&active);
        }
        self.close_ui();
    }

    /// Refuse the request because of something the page should know.
    fn abort(self: &Rc<Self>, name: &str, message: &str) {
        if let Some(active) = self.active.borrow_mut().take() {
            if !active.replied_go {
                active.page.passkey_reply(json!({
                    "action": "reject", "id": active.id, "name": name, "message": message,
                }));
            }
            self.cleanup(&active);
        }
        self.close_ui();
    }

    pub fn handle(self: &Rc<Self>, page: &Rc<Page>, message: PasskeyMsg) {
        match message.event.as_str() {
            "ready" => {
                if let Some(token) = message.data["token"].as_str() {
                    page.set_passkey_token(token);
                }
                // A new document cannot hear an old answer.
                if self
                    .active
                    .borrow()
                    .as_ref()
                    .is_some_and(|a| a.page.number == page.number)
                {
                    self.finish();
                }
            }
            "request" => {
                let payload = &message.data;
                let id = payload["id"].as_str().unwrap_or_default().to_owned();
                if self.active.borrow().is_some() {
                    page.passkey_reply(json!({
                        "action": "reject", "id": id, "name": "NotAllowedError",
                        "message": "Another passkey request is open",
                    }));
                    return;
                }
                let kind = payload["kind"].as_str().unwrap_or_default();
                let spec = if kind == "create" {
                    Spec::Create(CreateSpec {
                        rp_id: text(payload, "rpId"),
                        rp_name: text(payload, "rpName"),
                        user_name: text(payload, "userName"),
                        user_display_name: text(payload, "userDisplayName"),
                        user_handle: text(payload, "userHandle"),
                        target: None,
                    })
                } else {
                    let allow = payload["allow"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|a| a["id"].as_str().map(str::to_owned))
                        .collect();
                    Spec::Get(GetSpec {
                        rp_id: text(payload, "rpId"),
                        allow,
                        choices: Vec::new(),
                        chosen: None,
                    })
                };
                let serial = self.serial.get() + 1;
                self.serial.set(serial);
                *self.active.borrow_mut() = Some(Active {
                    page: page.clone(),
                    id,
                    serial,
                    spec,
                    auth_id: None,
                    replied_go: false,
                    done_ok: None,
                    saved: false,
                    asserted: None,
                });
                self.ensure_open();
            }
            "done" => self.done(&message.data),
            _ => {}
        }
    }

    fn ensure_open(self: &Rc<Self>) {
        let Some(serial) = self.active.borrow().as_ref().map(|active| active.serial) else {
            return;
        };
        let weak = Rc::downgrade(self);
        vault::ask(json!({ "do": "status" }), move |reply| {
            let Some(me) = weak.upgrade() else { return };
            if !me.current(serial) {
                return;
            }
            let state = reply
                .ok()
                .and_then(|r| r["state"].as_str().map(str::to_owned))
                .unwrap_or_default();
            if state == "open" {
                me.after_unlock();
                return;
            }
            let page = me.active.borrow().as_ref().map(|a| a.page.clone());
            let opened = Rc::downgrade(&me);
            let cancelled = Rc::downgrade(&me);
            me.passwords.unlock_for(
                page,
                move || {
                    if let Some(me) = opened.upgrade()
                        && me.current(serial)
                    {
                        me.passwords.close();
                        me.after_unlock();
                    }
                },
                move || {
                    if let Some(me) = cancelled.upgrade()
                        && me.current(serial)
                    {
                        me.abort("NotAllowedError", "The passkey request was cancelled");
                    }
                },
            );
        });
    }

    fn after_unlock(self: &Rc<Self>) {
        let Some((page, spec, serial)) = self
            .active
            .borrow()
            .as_ref()
            .map(|a| (a.page.clone(), a.spec.clone(), a.serial))
        else {
            return;
        };
        match spec {
            Spec::Create(_) => {
                let address = page.address().unwrap_or_default();
                let weak = Rc::downgrade(self);
                vault::ask(json!({ "do": "list", "page": address }), move |reply| {
                    let Some(me) = weak.upgrade() else { return };
                    if !me.current(serial) {
                        return;
                    }
                    let Ok(reply) = reply else {
                        me.abort("NotAllowedError", "The vault could not be read");
                        return;
                    };
                    me.choose_target(&reply);
                });
            }
            Spec::Get(get) => {
                let weak = Rc::downgrade(self);
                let rp_id = get.rp_id.clone();
                let allow = get.allow.clone();
                vault::ask(
                    json!({ "do": "passkey_list", "rp_id": rp_id }),
                    move |reply| {
                        let Some(me) = weak.upgrade() else { return };
                        if !me.current(serial) {
                            return;
                        }
                        let Ok(reply) = reply else {
                            me.abort("NotAllowedError", "The passkeys could not be read");
                            return;
                        };
                        let mut choices = Vec::new();
                        for p in reply["passkeys"].as_array().into_iter().flatten() {
                            let cid = text(p, "credential_id");
                            if !allow.is_empty() && !allow.iter().any(|a| a == &cid) {
                                continue;
                            }
                            let user = {
                                let u = text(p, "user");
                                if u.is_empty() {
                                    text(p, "user_name")
                                } else {
                                    u
                                }
                            };
                            choices.push(Choice {
                                cipher_id: text(p, "cipher_id"),
                                index: p["index"].as_u64().unwrap_or(0) as usize,
                                name: text(p, "name"),
                                user,
                                site: text(p, "rp_id"),
                            });
                        }
                        if choices.is_empty() {
                            me.abort("NotAllowedError", "No passkey is saved for this site");
                            return;
                        }
                        {
                            let mut active = me.active.borrow_mut();
                            let Some(active) = active.as_mut() else {
                                return;
                            };
                            if let Spec::Get(get) = &mut active.spec {
                                get.choices = choices.clone();
                            }
                        }
                        let rows: Vec<LoginItem> = choices
                            .iter()
                            .map(|c| LoginItem {
                                name: c.name.as_str().into(),
                                user: c.user.as_str().into(),
                                site: c.site.as_str().into(),
                                here: true,
                                has_code: false,
                                favourite: false,
                                kind: "login".into(),
                            })
                            .collect();
                        me.rows.set_vec(rows);
                        me.ui(|ui| {
                            ui.set_hit(0);
                            ui.set_error("".into());
                            ui.set_mode("pick".into());
                            ui.set_title("Use a passkey".into());
                            ui.set_text("Choose a login".into());
                            ui.set_open(true);
                        });
                    },
                );
            }
        }
    }

    fn choose_target(self: &Rc<Self>, reply: &Value) {
        let Some(create) = self.active.borrow().as_ref().and_then(|a| match &a.spec {
            Spec::Create(create) => Some(create.clone()),
            _ => None,
        }) else {
            return;
        };
        let here = reply["here"].as_u64().unwrap_or(0) as usize;
        let logins = reply["logins"].as_array().cloned().unwrap_or_default();
        let candidates: Vec<&Value> = logins.iter().take(here).collect();
        let mut target = candidates
            .iter()
            .find(|l| {
                !create.user_name.is_empty()
                    && l["user"]
                        .as_str()
                        .is_some_and(|u| u.eq_ignore_ascii_case(&create.user_name))
            })
            .map(|l| Target {
                id: l["id"].as_str().map(str::to_owned),
                name: text(l, "name"),
                user: text(l, "user"),
            });
        if target.is_none() && candidates.len() == 1 {
            let l = candidates[0];
            target = Some(Target {
                id: l["id"].as_str().map(str::to_owned),
                name: text(l, "name"),
                user: text(l, "user"),
            });
        }
        let new_name = if create.rp_name.is_empty() {
            create.rp_id.clone()
        } else {
            create.rp_name.clone()
        };
        let label = match &target {
            Some(t) if t.user.is_empty() => t.name.clone(),
            Some(t) => format!("{} ({})", t.name, t.user),
            None => format!("New login “{new_name}”"),
        };
        let who = if create.user_name.is_empty() {
            format!(
                "a passkey for {}",
                if create.rp_name.is_empty() {
                    &create.rp_id
                } else {
                    &create.rp_name
                }
            )
        } else {
            format!(
                "a passkey for {} as {}",
                if create.rp_name.is_empty() {
                    &create.rp_id
                } else {
                    &create.rp_name
                },
                create.user_name
            )
        };
        {
            let mut active = self.active.borrow_mut();
            let Some(active) = active.as_mut() else {
                return;
            };
            if let Spec::Create(create) = &mut active.spec {
                create.target = match &target {
                    Some(t) => Some(Target {
                        id: t.id.clone(),
                        name: new_name,
                        user: t.user.clone(),
                    }),
                    None => Some(Target {
                        id: None,
                        name: new_name,
                        user: String::new(),
                    }),
                };
            }
        }
        self.rows.set_vec(Vec::new());
        self.show(
            "confirm",
            "Create a passkey?",
            &format!("The site asks for {who}.\nIt will be saved in {label}."),
        );
    }

    fn accepted(self: &Rc<Self>) {
        let Some(mode) = self.ui(|ui| ui.get_mode()) else {
            return;
        };
        match mode.as_str() {
            "confirm" => self.create_go(),
            "pick" => {
                let hit = self.ui(|ui| ui.get_hit()).unwrap_or(0).max(0) as usize;
                self.chosen(hit);
            }
            _ => {}
        }
    }

    fn chosen(self: &Rc<Self>, row: usize) {
        let (choice, serial) = {
            let active = self.active.borrow();
            let Some(active) = active.as_ref() else {
                return;
            };
            let Spec::Get(get) = &active.spec else { return };
            (get.choices.get(row).cloned(), active.serial)
        };
        let Some(choice) = choice else { return };
        if let Some(active) = self.active.borrow_mut().as_mut()
            && let Spec::Get(get) = &mut active.spec
        {
            get.chosen = Some((choice.cipher_id.clone(), choice.index));
        }
        self.ui(|ui| {
            ui.set_mode("working".into());
            ui.set_title("Using a passkey".into());
            ui.set_text(
                format!(
                    "For {} as {}",
                    choice.site,
                    if choice.user.is_empty() {
                        &choice.name
                    } else {
                        &choice.user
                    }
                )
                .into(),
            );
        });
        let weak = Rc::downgrade(self);
        vault::ask(
            json!({ "do": "passkey_get", "id": choice.cipher_id, "index": choice.index }),
            move |reply| {
                let Some(me) = weak.upgrade() else { return };
                if !me.current(serial) {
                    return;
                }
                match reply.ok() {
                    Some(secret) => me.use_passkey(&secret),
                    None => me.abort("NotAllowedError", "The passkey could not be used"),
                }
            },
        );
    }

    fn make_authenticator(
        self: &Rc<Self>,
        serial: u64,
        then: impl FnOnce(&Rc<Self>, String) + 'static,
    ) {
        if !self.current(serial) {
            return;
        }
        let Some(page) = self.active.borrow().as_ref().map(|a| a.page.clone()) else {
            return;
        };
        page.devtools_call("WebAuthn.enable", json!({ "enableUI": false }), |_| {});
        let weak = Rc::downgrade(self);
        let reply_page = page.clone();
        page.devtools_call(
            "WebAuthn.addVirtualAuthenticator",
            json!({ "options": {
                "protocol": "ctap2",
                "ctap2Version": "ctap2_1",
                "transport": "internal",
                "hasResidentKey": true,
                "hasUserVerification": true,
                "isUserVerified": true,
                "automaticPresenceSimulation": true,
                "defaultBackupEligibility": true,
                "defaultBackupState": true,
            }}),
            move |reply| {
                let id = reply
                    .ok()
                    .and_then(|r| r["authenticatorId"].as_str().map(str::to_owned));
                let Some(me) = weak.upgrade() else {
                    if let Some(id) = id {
                        remove_authenticator(&reply_page, &id);
                    }
                    return;
                };
                if !me.current(serial) {
                    if let Some(id) = id {
                        remove_authenticator(&reply_page, &id);
                    }
                    return;
                }
                let Some(id) = id else {
                    me.abort("NotAllowedError", "The browser could not provide a passkey");
                    return;
                };
                then(&me, id);
            },
        );
    }

    fn create_go(self: &Rc<Self>) {
        let Some(serial) = self.active.borrow().as_ref().map(|active| active.serial) else {
            return;
        };
        self.ui(|ui| {
            ui.set_mode("working".into());
            ui.set_title("Creating a passkey".into());
            ui.set_error("".into());
        });
        self.make_authenticator(serial, move |me, id| {
            if !me.current(serial) {
                return;
            }
            let (page, request) = {
                let mut active = me.active.borrow_mut();
                let Some(active) = active.as_mut() else {
                    return;
                };
                active.auth_id = Some(id);
                active.replied_go = true;
                (active.page.clone(), active.id.clone())
            };
            page.passkey_reply(json!({ "action": "go", "id": request }));
        });
    }

    fn use_passkey(self: &Rc<Self>, secret: &Value) {
        let Some(credential_id) = secret["credential_id"].as_str().and_then(passkeys::to_std)
        else {
            self.abort("NotAllowedError", "The passkey is not valid");
            return;
        };
        let Some(private_key) = secret["private_key"].as_str().and_then(passkeys::to_std) else {
            self.abort("NotAllowedError", "The passkey is not valid");
            return;
        };
        let discoverable = secret["discoverable"] == true;
        let user_handle = secret["user_handle"].as_str().and_then(passkeys::to_std);
        let mut credential = json!({
            "credentialId": credential_id,
            "isResidentCredential": discoverable,
            "rpId": text(secret, "rp_id"),
            "privateKey": private_key,
            "signCount": secret["counter"].as_u64().unwrap_or(0),
            "userName": text(secret, "user_name"),
            "userDisplayName": text(secret, "user_display_name"),
            "backupEligibility": true,
            "backupState": true,
        });
        if let Some(handle) = user_handle
            && (discoverable || !handle.is_empty())
        {
            credential["userHandle"] = handle.into();
        }
        let Some(serial) = self.active.borrow().as_ref().map(|active| active.serial) else {
            return;
        };
        // The counter is in a second step, once the call returns.
        self.make_authenticator(serial, move |me, id| {
            let page = {
                let mut active = me.active.borrow_mut();
                let Some(active) = active.as_mut() else {
                    return;
                };
                active.auth_id = Some(id.clone());
                active.page.clone()
            };
            let weak2 = Rc::downgrade(me);
            page.devtools_call(
                "WebAuthn.addCredential",
                json!({ "authenticatorId": id, "credential": credential }),
                move |reply| {
                    let Some(me) = weak2.upgrade() else { return };
                    if !me.current(serial) {
                        return;
                    }
                    if reply.is_err() {
                        me.abort("NotAllowedError", "The passkey could not be used");
                        return;
                    }
                    let request = {
                        let mut active = me.active.borrow_mut();
                        let Some(active) = active.as_mut() else {
                            return;
                        };
                        active.replied_go = true;
                        active.id.clone()
                    };
                    if let Some(page) = me.active.borrow().as_ref().map(|a| a.page.clone()) {
                        page.passkey_reply(json!({ "action": "go", "id": request }));
                    }
                },
            );
        });
    }

    pub fn devtools_event(self: &Rc<Self>, page: &Rc<Page>, method: &str, params: Value) {
        let matches = {
            let active = self.active.borrow();
            let Some(active) = active.as_ref() else {
                return;
            };
            if active.page.number != page.number {
                return;
            }
            let auth = params["authenticatorId"].as_str().unwrap_or_default();
            active.auth_id.as_deref() == Some(auth)
        };
        if !matches {
            return;
        }
        match method {
            "WebAuthn.credentialAdded" => {
                let credential = params["credential"].clone();
                let created = {
                    let mut active = self.active.borrow_mut();
                    let Some(active) = active.as_mut() else {
                        return;
                    };
                    matches!(active.spec, Spec::Create(_))
                };
                if created {
                    self.save_created(credential, page);
                }
            }
            "WebAuthn.credentialAsserted" => {
                let credential = params["credential"].clone();
                if let Some(active) = self.active.borrow_mut().as_mut() {
                    active.asserted = Some(credential);
                }
            }
            _ => {}
        }
    }

    fn save_created(self: &Rc<Self>, credential: Value, page: &Rc<Page>) {
        let Some((create, serial)) = self.active.borrow().as_ref().and_then(|a| match &a.spec {
            Spec::Create(create) => Some((create.clone(), a.serial)),
            _ => None,
        }) else {
            return;
        };
        let Some(credential_id) = credential["credentialId"]
            .as_str()
            .and_then(passkeys::from_std)
        else {
            self.save_failed("the browser gave no credential");
            return;
        };
        let Some(private_key) = credential["privateKey"]
            .as_str()
            .and_then(passkeys::from_std)
        else {
            self.save_failed("the browser gave no key");
            return;
        };
        let user_handle = credential["userHandle"]
            .as_str()
            .and_then(passkeys::from_std)
            .unwrap_or(create.user_handle.clone());
        let rp_id = {
            let r = text(&credential, "rpId");
            if r.is_empty() {
                create.rp_id.clone()
            } else {
                r
            }
        };
        let user_name = {
            let u = text(&credential, "userName");
            if u.is_empty() {
                create.user_name.clone()
            } else {
                u
            }
        };
        let user_display_name = {
            let u = text(&credential, "userDisplayName");
            if u.is_empty() {
                create.user_display_name.clone()
            } else {
                u
            }
        };
        let request = json!({
            "do": "passkey_save",
            "id": create.target.as_ref().and_then(|t| t.id.clone()),
            "name": create.target.as_ref().map(|t| t.name.clone()).unwrap_or_create(&create.rp_name),
            "page": page.address().unwrap_or_default(),
            "rp_id": rp_id,
            "rp_name": create.rp_name,
            "user_name": user_name,
            "user_display_name": user_display_name,
            "user_handle": user_handle,
            "credential_id": credential_id,
            "private_key": private_key,
            "sign_count": credential["signCount"].as_u64().unwrap_or(1),
            "discoverable": credential["isResidentCredential"].as_bool().unwrap_or(true),
        });
        self.ui(|ui| {
            ui.set_title("Saving the passkey".into());
            ui.set_text("Adding it to your vault…".into());
        });
        let weak = Rc::downgrade(self);
        vault::ask(request, move |reply| {
            let Some(me) = weak.upgrade() else { return };
            if !me.current(serial) {
                return;
            }
            match reply {
                Ok(_) => {
                    if let Some(active) = me.active.borrow_mut().as_mut() {
                        active.saved = true;
                    }
                    me.finish();
                }
                Err(error) => me.save_failed(&error),
            }
        });
    }

    fn save_failed(self: &Rc<Self>, error: &str) {
        let active = self.active.borrow_mut().take();
        if let Some(active) = active {
            self.cleanup(&active);
        }
        self.ui(|ui| {
            ui.set_mode("error".into());
            ui.set_title("The passkey was not saved".into());
            ui.set_text("The site has it, but it is not in your vault.".into());
            ui.set_error(error.into());
            ui.set_open(true);
        });
    }

    fn done(self: &Rc<Self>, data: &Value) {
        let id = data["id"].as_str().unwrap_or_default();
        let ok = data["ok"] == true;
        let state = self
            .active
            .borrow()
            .as_ref()
            .filter(|a| a.id == id)
            .map(|a| {
                (
                    matches!(a.spec, Spec::Get(_)),
                    a.replied_go,
                    a.asserted.clone(),
                )
            });
        let Some((is_get, replied, asserted)) = state else {
            return;
        };
        if !is_get {
            if !ok {
                // Nothing was made after all.
                self.finish();
            }
            return;
        }
        if let Some(counter) = asserted
            && ok
        {
            self.remember_counter(&counter);
        }
        if let Some(active) = self.active.borrow_mut().as_mut() {
            active.done_ok = Some(ok);
        }
        if replied {
            self.finish();
        }
    }

    fn remember_counter(self: &Rc<Self>, credential: &Value) {
        let Some((id, index)) = self.active.borrow().as_ref().and_then(|a| match &a.spec {
            Spec::Get(get) => get.chosen.clone(),
            _ => None,
        }) else {
            return;
        };
        let counter = credential["signCount"].as_u64().unwrap_or(0) as u32;
        vault::ask(
            json!({ "do": "passkey_counter", "id": id, "index": index, "counter": counter }),
            |_| {},
        );
    }

    pub fn key(self: &Rc<Self>, text: &str, _shift: bool, _control: bool) -> bool {
        if !self.is_open() {
            return false;
        }
        let mode = self.ui(|ui| ui.get_mode()).unwrap_or_default();
        let is = |key: Key| text.starts_with(char::from(key));
        if mode == "error" {
            if is(Key::Escape) || is(Key::Return) {
                self.finish_error();
            }
            return true;
        }
        if mode == "working" {
            if is(Key::Escape) {
                self.cancelled();
            }
            return true;
        }
        if is(Key::Escape) {
            self.cancelled();
            return true;
        }
        if is(Key::Return) {
            self.accepted();
            return true;
        }
        if mode == "pick" && (is(Key::UpArrow) || is(Key::DownArrow)) {
            let count = self.rows.row_count() as i32;
            if count > 0 {
                let hit = self.ui(|ui| ui.get_hit()).unwrap_or(0);
                let step = if is(Key::UpArrow) { count - 1 } else { 1 };
                self.ui(|ui| ui.set_hit((hit + step) % count));
            }
            return true;
        }
        true
    }

    fn finish_error(&self) {
        if let Some(active) = self.active.borrow_mut().take() {
            self.cleanup(&active);
        }
        self.close_ui();
    }

    fn cancelled(self: &Rc<Self>) {
        if !self.is_open() {
            return;
        }
        let mode = self.ui(|ui| ui.get_mode()).unwrap_or_default();
        if mode == "error" {
            self.finish_error();
            return;
        }
        self.abort("NotAllowedError", "The passkey request was cancelled");
    }

    /// Close without telling the page anything (the tab is going away).
    pub fn cancel_active(self: &Rc<Self>) {
        if self.is_open() {
            self.abort("AbortError", "The passkey request was cancelled");
        } else if let Some(active) = self.active.borrow_mut().take() {
            self.cleanup(&active);
            if !active.replied_go {
                active.page.passkey_reply(json!({
                    "action": "reject", "id": active.id, "name": "AbortError",
                    "message": "The passkey request was cancelled",
                }));
            }
        }
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_owned()
}

trait OrCreate {
    fn unwrap_or_create(self, name: &str) -> String;
}

impl OrCreate for Option<String> {
    fn unwrap_or_create(self, name: &str) -> String {
        self.filter(|n| !n.is_empty())
            .unwrap_or_else(|| name.to_owned())
    }
}
