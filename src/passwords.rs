//! The password panel: finds logins, fills them into the page, and copies them.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel, platform::Key};
use zeroize::Zeroizing;

use crate::{
    Keyboard, LoginItem, MainWindow, PartItem, Vault,
    fields::{Field, Used},
    vault::{self, Reply},
    web::{Page, origin},
};

const ROWS: usize = 7;
const HINTS: usize = 5;
/// How long an offer to save waits.
const OFFERED: Duration = Duration::from_secs(40);
/// Suggestions cannot be clicked at once, so that a page cannot make them appear
/// under a click that was meant for something else.
const SETTLE: Duration = Duration::from_millis(300);
/// Filling moves the keyboard between fields, which is not a reason to suggest.
const FILLED: Duration = Duration::from_millis(700);
/// How long something copied stays on the clipboard.
const COPIED: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct Login {
    id: String,
    name: String,
    user: String,
    site: String,
    has_code: bool,
    favourite: bool,
    kind: String,
    /// What a search looks through.
    words: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Fill,
    /// Only its one-time code.
    Code,
    Copy(&'static str),
    View,
    Edit,
    FillItem,
    /// Delete it for good.
    Purge,
}

impl Login {
    fn row(&self, here: bool) -> LoginItem {
        LoginItem {
            name: self.name.as_str().into(),
            user: self.user.as_str().into(),
            site: self.site.as_str().into(),
            here,
            has_code: self.has_code,
            favourite: self.favourite,
            kind: self.kind.as_str().into(),
        }
    }
}

/// What an item of a kind can have: its name in the vault, what to call it, and
/// whether it is secret.
fn form(kind: &str) -> Vec<(&'static str, &'static str, bool)> {
    let mut all = match kind {
        "card" => vec![
            ("holder", "Name on card", false),
            ("number", "Number", true),
            ("brand", "Brand", false),
            ("month", "Expiry month", false),
            ("year", "Expiry year", false),
            ("cvv", "Security code", true),
        ],
        "identity" => vec![
            ("title", "Title", false),
            ("first", "First name", false),
            ("middle", "Middle name", false),
            ("last", "Last name", false),
            ("email", "Email", false),
            ("phone", "Phone", false),
            ("address1", "Address", false),
            ("address2", "Address, line 2", false),
            ("address3", "Address, line 3", false),
            ("city", "City", false),
            ("state", "State", false),
            ("postcode", "Postcode", false),
            ("country", "Country", false),
            ("user", "Username", false),
            ("ssn", "Social security number", true),
            ("license", "Licence number", true),
            ("passport", "Passport number", true),
        ],
        _ => Vec::new(),
    };
    all.push(("notes", "Notes", false));
    all
}

/// An item that is being made or changed.
struct Editing {
    id: Option<String>,
    kind: String,
    /// What was typed, by the name of the part.
    typed: HashMap<&'static str, Zeroizing<String>>,
    password: Option<Zeroizing<String>>,
}

/// What new passwords can be made of, by the name that the vault knows.
const STYLES: [(&str, &str); 4] = [
    ("groups", "Easy to type"),
    ("symbols", "With symbols"),
    ("words", "Words"),
    ("pin", "Digits"),
];

type UnlockHooks = (Box<dyn FnOnce()>, Box<dyn FnOnce()>);

pub struct Passwords {
    window: slint::Weak<MainWindow>,
    /// The page that was shown when the panel opened.
    page: RefCell<Option<Rc<Page>>>,
    logins: RefCell<Vec<Login>>,
    /// How many of them are for this page. They come first.
    here: Cell<usize>,
    found: RefCell<Vec<usize>>,
    rows: Rc<VecModel<LoginItem>>,
    /// The item that is looked at, and the names of its parts.
    viewed: RefCell<Option<(Login, Vec<String>)>>,
    /// The master password that it needed, while it is looked at.
    view_password: RefCell<Option<Zeroizing<String>>>,
    parts: Rc<VecModel<PartItem>>,
    editing: RefCell<Option<Editing>>,
    /// The names of the items in the trash, as the vault knows them.
    trashed: RefCell<Vec<String>>,
    trash: Rc<VecModel<LoginItem>>,
    form: Rc<VecModel<PartItem>>,
    style: Cell<usize>,
    /// What needs the master password first.
    guarded: RefCell<Option<(String, Want)>>,
    /// The login that is changed, or nothing for a new one.
    changing: RefCell<Option<Login>>,
    /// What is saved once the master password is given.
    saving: RefCell<Option<Value>>,
    /// The kind of code that the server asked for.
    code_kind: Cell<Option<u64>>,
    /// Answers for a panel that was closed since are not used.
    turn: Cell<u64>,
    /// The page with the suggestions, and the logins in them.
    hint_page: RefCell<Option<Rc<Page>>>,
    hints: RefCell<Vec<Login>>,
    hint_rows: Rc<VecModel<LoginItem>>,
    hint_turn: Cell<u64>,
    /// The suggestions are for a one-time code.
    hint_code: Cell<bool>,
    copy_codes: Cell<bool>,
    /// What is being saved was made in the panel, so the page lacks it.
    made: Cell<bool>,
    hinted: Cell<Option<Instant>>,
    /// A login that could be saved, and the page it was used on.
    offered: RefCell<Option<(Rc<Page>, Value)>>,
    offer_saving: Cell<bool>,
    offer_left: Timer,
    /// Sites that are never asked about.
    never: PathBuf,
    filled: Cell<Option<Instant>>,
    clipboard: RefCell<Option<Child>>,
    clearing: Timer,
    /// What waits for the vault to open, or for the panel to be given up.
    unlock_hooks: RefCell<Option<UnlockHooks>>,
}

impl Passwords {
    pub fn new(window: &MainWindow, profile: &Path) -> Rc<Self> {
        let never = profile.join("never-save.json");
        let all = Rc::new(Self {
            window: window.as_weak(),
            page: RefCell::default(),
            logins: RefCell::default(),
            here: Cell::default(),
            found: RefCell::default(),
            rows: Rc::default(),
            viewed: RefCell::default(),
            view_password: RefCell::default(),
            parts: Rc::default(),
            editing: RefCell::default(),
            trashed: RefCell::default(),
            trash: Rc::default(),
            form: Rc::default(),
            style: Cell::default(),
            guarded: RefCell::default(),
            changing: RefCell::default(),
            saving: RefCell::default(),
            code_kind: Cell::default(),
            turn: Cell::default(),
            hint_page: RefCell::default(),
            hints: RefCell::default(),
            hint_rows: Rc::default(),
            hint_turn: Cell::default(),
            hint_code: Cell::default(),
            copy_codes: Cell::new(true),
            made: Cell::default(),
            hinted: Cell::default(),
            offered: RefCell::default(),
            offer_saving: Cell::default(),
            offer_left: Timer::default(),
            never,
            filled: Cell::default(),
            clipboard: RefCell::default(),
            clearing: Timer::default(),
            unlock_hooks: RefCell::default(),
        });
        let ui = window.global::<Vault>();
        ui.set_logins(all.rows.clone().into());
        ui.set_hints(all.hint_rows.clone().into());
        ui.set_parts(all.parts.clone().into());
        ui.set_form(all.form.clone().into());
        ui.set_trash(all.trash.clone().into());
        ui.set_style(STYLES[0].1.into());
        macro_rules! on {
            ($event:ident, |$me:ident $(, $arg:ident)*| $do:expr) => {{
                let $me = Rc::downgrade(&all);
                ui.$event(move |$($arg),*| {
                    if let Some($me) = $me.upgrade() {
                        $do;
                    }
                });
            }};
        }
        on!(on_closed, |me| me.close());
        on!(on_submitted, |me| me.submit());
        on!(on_edited, |me, text| me.search(&text));
        on!(on_chosen, |me, i| me.pick(i as usize));
        on!(on_viewed, |me, i| me.want(i as usize, Want::View));
        on!(on_part_chosen, |me, i| me.copy_part(i as usize));
        on!(on_deleted, |me| me.delete());
        on!(on_favoured, |me| me.favour_viewed());
        on!(on_trash_opened, |me| me.later(|me| me.show_trash()));
        on!(on_restored, |me| me.restore());
        on!(on_purged, |me| me.purge());
        on!(on_trash_left, |me| me.later(|me| me.leave_trash()));
        on!(on_form_edited, |me, i, text| me.typed(i as usize, &text));
        on!(on_kind_chosen, |me, kind| me
            .later(move |me| me.compose_item(&kind)));
        on!(on_back, |me| me.leave_view());
        on!(on_style_changed, |me| me.next_style());
        on!(on_compose, |me| me.later(|me| me.compose(None)));
        on!(on_generate, |me| me.generate());
        on!(on_hint_chosen, |me, i| me.take_hint(i as usize));
        on!(on_offer_accepted, |me| me.accept_offer());
        on!(on_offer_declined, |me| me.drop_offer());
        on!(on_offer_never, |me| me.never_offer());
        on!(on_lock, |me| me.lock());
        on!(on_pin_opened, |me| me.later(|me| me.show_pin()));
        on!(on_pin_removed, |me| me.set_pin(None));
        on!(on_master_chosen, |me| me.later(|me| {
            me.ui(|ui| {
                ui.set_has_pin(false);
                ui.set_password("".into());
                ui.set_error("".into());
            });
            me.state("locked");
        }));
        on!(on_logout, |me| me.logout());
        all
    }

    fn ui<T>(&self, use_it: impl FnOnce(Vault) -> T) -> Option<T> {
        Some(use_it(self.window.upgrade()?.global::<Vault>()))
    }

    pub fn copy_codes(&self, on: bool) {
        self.copy_codes.set(on);
    }

    pub fn is_open(&self) -> bool {
        self.ui(|ui| ui.get_open()).unwrap_or(false)
    }

    pub fn open(self: &Rc<Self>, page: Option<Rc<Page>>) {
        self.close_hints();
        self.turn.set(self.turn.get() + 1);
        *self.page.borrow_mut() = page;
        self.ui(|ui| {
            ui.set_state("wait".into());
            ui.set_error("".into());
            ui.set_search("".into());
            ui.set_turn(ui.get_turn().wrapping_add(1));
            ui.set_open(true);
        });
        self.load();
    }

    fn fire_open(&self) {
        if let Some((opened, _)) = self.unlock_hooks.borrow_mut().take() {
            opened();
        }
    }

    /// Open or unlock the vault, and then do something. If the panel goes
    /// away without that, do the other thing.
    pub fn unlock_for(
        self: &Rc<Self>,
        page: Option<Rc<Page>>,
        opened: impl FnOnce() + 'static,
        cancelled: impl FnOnce() + 'static,
    ) {
        if self.is_open() && self.ui(|ui| ui.get_state()) == Some("open".into()) {
            opened();
            return;
        }
        *self.unlock_hooks.borrow_mut() = Some((Box::new(opened), Box::new(cancelled)));
        if !self.is_open() {
            self.open(page);
        }
    }

    /// Close the panel, and forget what was in it.
    pub fn close(&self) {
        self.close_hints();
        let hooks = self.unlock_hooks.borrow_mut().take();
        if let Some((_, cancelled)) = hooks {
            cancelled();
        }
        if !self.is_open() {
            return;
        }
        self.turn.set(self.turn.get() + 1);
        self.page.borrow_mut().take();
        self.guarded.borrow_mut().take();
        self.forget_view();
        self.forget_form();
        self.forget_trash();
        self.changing.borrow_mut().take();
        self.saving.borrow_mut().take();
        self.code_kind.set(None);
        self.logins.borrow_mut().clear();
        self.found.borrow_mut().clear();
        self.ui(|ui| {
            ui.set_open(false);
            ui.set_password("".into());
            ui.set_code("".into());
            ui.set_pin_again("".into());
            ui.set_edit_secret("".into());
            ui.set_busy(false);
        });
        if let Some(window) = self.window.upgrade() {
            window.invoke_focus_page();
        }
    }

    fn ask(self: &Rc<Self>, request: Value, done: impl FnOnce(&Rc<Self>, Reply) + 'static) {
        let me = Rc::downgrade(self);
        let turn = self.turn.get();
        self.ui(|ui| ui.set_busy(true));
        vault::ask(request, move |reply| {
            if let Some(me) = me.upgrade().filter(|me| me.turn.get() == turn) {
                me.ui(|ui| ui.set_busy(false));
                done(&me, reply);
            }
        });
    }

    /// Fields that appear during a key press do not get the keyboard.
    fn later(self: &Rc<Self>, act: impl FnOnce(&Rc<Self>) + 'static) {
        let me = Rc::downgrade(self);
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(me) = me.upgrade().filter(|me| me.is_open()) {
                act(&me);
            }
        });
    }

    /// Whether Enter is for a button. One that went away cannot say so itself.
    fn on_button(&self) -> bool {
        let window = self.window.upgrade();
        window.is_some_and(|w| w.global::<Keyboard>().get_on_button())
    }

    fn state(&self, state: &str) {
        if let Some(window) = self.window.upgrade() {
            window.global::<Keyboard>().set_on_button(false);
        }
        self.ui(|ui| {
            ui.set_state(state.into());
            ui.set_turn(ui.get_turn().wrapping_add(1));
        });
    }

    fn error(&self, error: &str) {
        let mut letters = error.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string());
        let text = first.unwrap_or_default() + letters.as_str();
        self.ui(|ui| ui.set_error(text.into()));
    }

    fn address(&self) -> Option<String> {
        self.page.borrow().as_ref()?.address()
    }

    /// Find out what the vault needs, and show that.
    fn load(self: &Rc<Self>) {
        self.ask(json!({ "do": "status" }), |me, reply| match reply {
            Err(error) => {
                me.state("broken");
                me.error(&error);
            }
            Ok(status) => {
                let text = |name: &str| status[name].as_str().unwrap_or_default().to_owned();
                me.ui(|ui| {
                    ui.set_has_pin(status["pin"] == true);
                    if !text("email").is_empty() {
                        ui.set_email(text("email").into());
                    }
                });
                match text("state").as_str() {
                    "open" => {
                        me.fire_open();
                        me.list();
                    }
                    state => me.state(state),
                }
            }
        });
    }

    fn list(self: &Rc<Self>) {
        let address = self.address().filter(|a| a.starts_with("http"));
        self.ask(json!({ "do": "list", "page": address }), |me, reply| {
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => return me.error(&error),
            };
            *me.logins.borrow_mut() = logins(&reply, usize::MAX);
            me.here.set(reply["here"].as_u64().unwrap_or(0) as usize);
            me.state("open");
            let typed = me.ui(|ui| ui.get_search()).unwrap_or_default();
            me.search(&typed);
        });
    }

    fn search(&self, text: &str) {
        let logins = self.logins.borrow();
        let wanted = text.to_lowercase();
        let wanted: Vec<&str> = wanted.split_whitespace().collect();
        let fits = |l: &Login| wanted.iter().all(|w| l.words.contains(w));
        let mut found: Vec<usize> = (0..logins.len()).filter(|i| fits(&logins[*i])).collect();
        let typed = wanted.join(" ");
        found.sort_by_key(|i| (*i >= self.here.get(), distance(&logins[*i].name, &typed)));
        found.truncate(ROWS);
        let rows = found.iter().map(|i| logins[*i].row(*i < self.here.get()));
        self.rows.set_vec(rows.collect::<Vec<_>>());
        *self.found.borrow_mut() = found;
        self.ui(|ui| ui.set_hit(0));
    }

    fn submit(self: &Rc<Self>) {
        let Some(ui) = self.window.upgrade() else {
            return;
        };
        let ui = ui.global::<Vault>();
        if ui.get_busy() {
            return;
        }
        ui.set_error("".into());
        let password = ui.get_password();
        match ui.get_state().as_str() {
            "new" | "code" => {
                let mut request = json!({
                    "do": "login",
                    "server": ui.get_server().as_str(),
                    "email": ui.get_email().as_str(),
                    "password": password.as_str(),
                });
                if let Some(kind) = self.code_kind.get() {
                    request["kind"] = kind.into();
                    request["code"] = ui.get_code().as_str().into();
                }
                self.ask(request, |me, reply| match reply {
                    Err(error) => me.error(&error),
                    Ok(reply) => match reply["code_from"].as_str() {
                        Some(from) => {
                            me.code_kind.set(reply["kind"].as_u64());
                            me.ui(|ui| ui.set_code_from(from.into()));
                            me.state("code");
                        }
                        None => me.opened(),
                    },
                });
            }
            "pin" => {
                if password != ui.get_pin_again() {
                    return self.error("The two are not the same");
                }
                self.set_pin(Some(&password));
            }
            "locked" if ui.get_has_pin() => {
                let request = json!({ "do": "unlock_pin", "pin": password.as_str() });
                self.ask(request, |me, reply| match reply {
                    Err(error) => {
                        me.ui(|ui| ui.set_password("".into()));
                        me.error(&error);
                        // The PIN may be gone now.
                        me.load();
                    }
                    Ok(_) => me.opened(),
                });
            }
            "locked" => {
                let request = json!({ "do": "unlock", "password": password.as_str() });
                self.ask(request, |me, reply| match reply {
                    Err(error) => {
                        me.ui(|ui| ui.set_password("".into()));
                        me.error(&error);
                    }
                    Ok(_) => me.opened(),
                });
            }
            "edit" => self.save(),
            "item" => self.save_item(),
            "guarded" if self.saving.borrow().is_some() => {
                self.send(Some(password.to_string()));
            }
            "guarded" => {
                let wanted = self.guarded.borrow().clone();
                if let Some((id, want)) = wanted {
                    self.get(id, want, Some(password.to_string()));
                }
            }
            _ => {}
        }
    }

    /// Show the form for a new login, or for one that is there.
    fn compose(self: &Rc<Self>, row: Option<usize>) {
        let login = row.and_then(|row| {
            let logins = self.logins.borrow();
            Some(logins[*self.found.borrow().get(row)?].clone())
        });
        if row.is_some() && login.is_none() {
            return;
        }
        let fresh = login.is_none();
        let (name, user) = match &login {
            Some(login) => (login.name.clone(), login.user.clone()),
            None => {
                let site = self.address().and_then(|a| origin(&a)).unwrap_or_default();
                let host = site.split("://").last().unwrap_or_default();
                let host = host.strip_prefix("www.").unwrap_or(host);
                (host.to_owned(), String::new())
            }
        };
        *self.changing.borrow_mut() = login;
        self.ui(|ui| {
            ui.set_error("".into());
            ui.set_edit_new(fresh);
            ui.set_edit_name(name.into());
            ui.set_edit_user(user.into());
            ui.set_edit_secret("".into());
        });
        self.state("edit");
        if fresh {
            self.generate();
        }
    }

    fn generate(self: &Rc<Self>) {
        let (style, _) = STYLES[self.style.get()];
        self.ask(
            json!({ "do": "generate", "style": style }),
            |me, reply| match reply {
                Ok(reply) => {
                    let text = reply["text"].as_str().unwrap_or_default();
                    me.ui(|ui| ui.set_edit_secret(text.into()));
                }
                Err(error) => me.error(&error),
            },
        );
    }

    fn next_style(self: &Rc<Self>) {
        self.style.set((self.style.get() + 1) % STYLES.len());
        self.ui(|ui| ui.set_style(STYLES[self.style.get()].1.into()));
        self.generate();
    }

    fn kind(&self, row: usize) -> Option<String> {
        let (found, logins) = (self.found.borrow(), self.logins.borrow());
        found.get(row).map(|i| logins[*i].kind.clone())
    }

    /// Logins are filled, and everything else is looked at.
    fn pick(self: &Rc<Self>, row: usize) {
        let login = self.kind(row).is_some_and(|k| k == "login");
        self.want(row, if login { Want::Fill } else { Want::View });
    }

    fn forget_form(&self) {
        self.editing.borrow_mut().take();
        self.form.set_vec(Vec::new());
    }

    /// The form for a new card, identity or note.
    fn compose_item(&self, kind: &str) {
        self.ui(|ui| ui.set_edit_name("".into()));
        self.show_form(None, kind, &Value::Null, None);
    }

    fn show_form(
        &self,
        id: Option<String>,
        kind: &str,
        reply: &Value,
        password: Option<Zeroizing<String>>,
    ) {
        let now = |name: &str| {
            let mut parts = reply["parts"].as_array().into_iter().flatten();
            parts.find(|p| p["id"] == name)
        };
        let rows = form(kind).into_iter().map(|(name, label, secret)| {
            let there = now(name);
            PartItem {
                label: match there {
                    Some(_) if secret => format!("{label}, empty keeps it").into(),
                    _ => label.into(),
                },
                value: there
                    .and_then(|p| p["value"].as_str())
                    .unwrap_or_default()
                    .into(),
                secret,
            }
        });
        self.form.set_vec(rows.collect::<Vec<_>>());
        self.ui(|ui| {
            ui.set_error("".into());
            ui.set_edit_new(id.is_none());
            ui.set_edit_kind(kind.into());
            ui.set_in_notes(false);
        });
        *self.editing.borrow_mut() = Some(Editing {
            id,
            kind: kind.into(),
            typed: HashMap::new(),
            password,
        });
        self.state("item");
    }

    fn typed(&self, i: usize, text: &str) {
        if let Some(editing) = &mut *self.editing.borrow_mut()
            && let Some((name, ..)) = form(&editing.kind).get(i)
        {
            editing.typed.insert(name, Zeroizing::new(text.to_owned()));
        }
    }

    fn save_item(self: &Rc<Self>) {
        let name = self.ui(|ui| ui.get_edit_name()).unwrap_or_default();
        let request = self.editing.borrow().as_ref().map(|editing| {
            let secrets: Vec<_> = form(&editing.kind).into_iter().filter(|f| f.2).collect();
            // A secret that was typed and taken away again stays as it was.
            let kept = |name: &str, text: &str| {
                text.is_empty() && secrets.iter().any(|(secret, ..)| *secret == name)
            };
            let typed = editing
                .typed
                .iter()
                .filter(|(name, text)| !kept(name, text));
            let parts: serde_json::Map<String, Value> = typed
                .map(|(name, text)| ((*name).to_owned(), text.as_str().into()))
                .collect();
            let mut request = json!({
                "do": "save_item",
                "id": editing.id,
                "kind": editing.kind,
                "name": name.as_str(),
                "parts": parts,
            });
            if let Some(password) = &editing.password {
                request["password"] = password.as_str().into();
            }
            request
        });
        *self.saving.borrow_mut() = request;
        self.made.set(false);
        self.send(None);
    }

    fn forget_view(&self) {
        self.viewed.borrow_mut().take();
        self.view_password.borrow_mut().take();
        self.parts.set_vec(Vec::new());
        self.ui(|ui| ui.set_armed(false));
    }

    fn leave_view(&self) {
        self.forget_view();
        self.ui(|ui| ui.set_error("".into()));
        self.state("open");
    }

    fn show_view(&self, id: &str, reply: &Value, password: Option<Zeroizing<String>>) {
        let login = self.logins.borrow().iter().find(|l| l.id == id).cloned();
        let Some(login) = login else { return };
        let text = |part: &Value, name: &str| part[name].as_str().unwrap_or_default().to_owned();
        let parts: Vec<&Value> = reply["parts"].as_array().into_iter().flatten().collect();
        let rows = parts.iter().map(|part| PartItem {
            label: text(part, "label").into(),
            value: text(part, "value").replace('\n', " ").into(),
            secret: part["value"].is_null(),
        });
        self.parts.set_vec(rows.collect::<Vec<_>>());
        let names = parts.iter().map(|part| text(part, "id")).collect();
        self.ui(|ui| {
            ui.set_view_name(login.name.as_str().into());
            ui.set_view_favourite(login.favourite);
            ui.set_part(0);
            ui.set_armed(false);
        });
        *self.viewed.borrow_mut() = Some((login, names));
        *self.view_password.borrow_mut() = password;
        self.state("view");
    }

    /// What is asked about the item that is looked at.
    fn about_viewed(&self, what: &str) -> Option<Value> {
        let viewed = self.viewed.borrow();
        let mut request = json!({ "do": what, "id": viewed.as_ref()?.0.id });
        if let Some(password) = &*self.view_password.borrow() {
            request["password"] = password.as_str().into();
        }
        Some(request)
    }

    fn copy_part(self: &Rc<Self>, i: usize) {
        let part = self
            .viewed
            .borrow()
            .as_ref()
            .and_then(|v| v.1.get(i).cloned());
        let Some((mut request, part)) = self.about_viewed("copy").zip(part) else {
            return;
        };
        request["part"] = part.into();
        self.ui(|ui| ui.set_part(i as i32));
        self.ask(request, |me, reply| {
            let copied = reply.and_then(|r| {
                me.copy(r["text"].as_str().unwrap_or_default())
                    .map_err(|e| e.to_string())
            });
            match copied {
                Ok(()) => me.close(),
                Err(error) => me.error(&error),
            }
        });
    }

    fn delete(self: &Rc<Self>) {
        if !self.ui(|ui| ui.get_armed()).unwrap_or(false) {
            self.ui(|ui| ui.set_armed(true));
            return;
        }
        let Some(request) = self.about_viewed("delete") else {
            return;
        };
        self.ask(request, |me, reply| match reply {
            Ok(_) => {
                me.forget_view();
                me.list();
            }
            Err(error) => me.error(&error),
        });
    }

    /// Make an item a favourite, or no longer. It moves when the panel opens
    /// again, and not under the user's hands.
    fn favour(self: &Rc<Self>, id: String) {
        let now = self
            .logins
            .borrow()
            .iter()
            .any(|l| l.id == id && l.favourite);
        let request = json!({ "do": "favourite", "id": id, "on": !now });
        self.ask(request, move |me, reply| {
            if let Err(error) = reply {
                return me.error(&error);
            }
            let mut logins = me.logins.borrow_mut();
            let Some(i) = logins.iter().position(|l| l.id == id) else {
                return;
            };
            logins[i].favourite = !now;
            if let Some(row) = me.found.borrow().iter().position(|f| *f == i) {
                me.rows.set_row_data(row, logins[i].row(i < me.here.get()));
            }
            if me.viewed.borrow().as_ref().is_some_and(|v| v.0.id == id) {
                me.ui(|ui| ui.set_view_favourite(!now));
            }
        });
    }

    fn favour_viewed(self: &Rc<Self>) {
        let id = self.viewed.borrow().as_ref().map(|v| v.0.id.clone());
        if let Some(id) = id {
            self.favour(id);
        }
    }

    fn forget_trash(&self) {
        self.trashed.borrow_mut().clear();
        self.trash.set_vec(Vec::new());
        self.ui(|ui| ui.set_armed(false));
    }

    fn show_trash(self: &Rc<Self>) {
        self.ask(json!({ "do": "trash" }), |me, reply| {
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => return me.error(&error),
            };
            let items: Vec<&Value> = reply["items"].as_array().into_iter().flatten().collect();
            let text = |i: &Value, name: &str| i[name].as_str().unwrap_or_default().to_owned();
            let rows = items.iter().map(|i| LoginItem {
                name: text(i, "name").into(),
                user: format!("Deleted on {}", text(i, "deleted")).into(),
                kind: text(i, "kind").into(),
                ..Default::default()
            });
            me.trash.set_vec(rows.collect::<Vec<_>>());
            *me.trashed.borrow_mut() = items.iter().map(|i| text(i, "id")).collect();
            me.ui(|ui| {
                ui.set_error("".into());
                ui.set_password("".into());
                let last = items.len().saturating_sub(1) as i32;
                ui.set_trash_hit(ui.get_trash_hit().clamp(0, last));
                ui.set_armed(false);
            });
            me.state("trash");
        });
    }

    fn leave_trash(self: &Rc<Self>) {
        self.forget_trash();
        self.ui(|ui| {
            ui.set_error("".into());
            ui.set_trash_hit(0);
        });
        self.list();
    }

    fn trash_hit(&self) -> Option<String> {
        let hit = self.ui(|ui| ui.get_trash_hit())?.max(0) as usize;
        self.trashed.borrow().get(hit).cloned()
    }

    fn restore(self: &Rc<Self>) {
        let Some(id) = self.trash_hit() else { return };
        self.ask(
            json!({ "do": "restore", "id": id }),
            |me, reply| match reply {
                Ok(_) => me.show_trash(),
                Err(error) => me.error(&error),
            },
        );
    }

    fn purge(self: &Rc<Self>) {
        let Some(id) = self.trash_hit() else { return };
        if self.ui(|ui| ui.get_armed()).unwrap_or(false) {
            self.get(id, Want::Purge, None);
        } else {
            self.ui(|ui| ui.set_armed(true));
        }
    }

    fn save(self: &Rc<Self>) {
        let login = self.changing.borrow().clone();
        let page = self.address().filter(|a| origin(a).is_some());
        let request = self.ui(|ui| {
            let secret = ui.get_edit_secret();
            json!({
                "do": "save",
                "id": login.map(|l| l.id),
                "name": ui.get_edit_name().as_str(),
                "user": ui.get_edit_user().as_str(),
                "secret": (!secret.is_empty()).then_some(secret.as_str()),
                "page": page,
            })
        });
        *self.saving.borrow_mut() = request;
        self.made.set(true);
        self.send(None);
    }

    fn send(self: &Rc<Self>, password: Option<String>) {
        let Some(mut request) = self.saving.borrow().clone() else {
            return;
        };
        if let Some(password) = password {
            request["password"] = password.into();
        }
        let here = match &*self.changing.borrow() {
            Some(login) => {
                let logins = self.logins.borrow();
                logins
                    .iter()
                    .take(self.here.get())
                    .any(|l| l.id == login.id)
            }
            None => true,
        };
        let saved = request.clone();
        let made = self.made.get();
        self.ask(request, move |me, reply| match reply {
            Err(error) if error == "guarded" => me.state("guarded"),
            Err(error) => {
                me.ui(|ui| ui.set_password("".into()));
                me.error(&error);
            }
            Ok(_) => {
                let text = |name: &str| saved[name].as_str().unwrap_or_default();
                let page = me.page.borrow().clone();
                me.close();
                me.filled.set(Some(Instant::now()));
                // What was offered is in the page already.
                if let Some(page) = page.filter(|_| made && here && !text("secret").is_empty()) {
                    page.fill(text("page"), text("user"), text("secret"), "", true);
                }
            }
        });
    }

    fn opened(self: &Rc<Self>) {
        self.code_kind.set(None);
        self.ui(|ui| {
            ui.set_password("".into());
            ui.set_code("".into());
        });
        self.fire_open();
        self.list();
    }

    fn show_pin(&self) {
        self.ui(|ui| {
            ui.set_error("".into());
            ui.set_password("".into());
            ui.set_pin_again("".into());
        });
        self.state("pin");
    }

    fn leave_pin(&self) {
        self.show_pin();
        self.state("open");
    }

    fn set_pin(self: &Rc<Self>, pin: Option<&str>) {
        let on = pin.is_some();
        self.ask(
            json!({ "do": "set_pin", "pin": pin }),
            move |me, reply| match reply {
                Ok(_) => {
                    me.ui(|ui| ui.set_has_pin(on));
                    me.leave_pin();
                }
                Err(error) => me.error(&error),
            },
        );
    }

    fn lock(self: &Rc<Self>) {
        self.logins.borrow_mut().clear();
        self.ask(json!({ "do": "lock" }), |me, _| me.load());
    }

    fn logout(self: &Rc<Self>) {
        self.logins.borrow_mut().clear();
        self.ask(json!({ "do": "logout" }), |me, _| me.load());
    }

    fn want(self: &Rc<Self>, row: usize, want: Want) {
        let id = {
            let found = self.found.borrow();
            let logins = self.logins.borrow();
            found.get(row).map(|i| logins[*i].id.clone())
        };
        if let Some(id) = id {
            self.get(id, want, None);
        }
    }

    fn get(self: &Rc<Self>, id: String, want: Want, password: Option<String>) {
        let mut request = match want {
            Want::Fill | Want::Code => {
                let Some(address) = self.address() else {
                    return self.error("There is no page to fill");
                };
                json!({ "do": "fill", "id": id, "page": address })
            }
            Want::Copy(part) => json!({ "do": "copy", "id": id, "part": part }),
            Want::View | Want::Edit => json!({ "do": "view", "id": id }),
            Want::FillItem => {
                let Some(address) = self.address() else {
                    return self.error("There is no page to fill");
                };
                json!({ "do": "fill_item", "id": id, "page": address })
            }
            Want::Purge => json!({ "do": "purge", "id": id }),
        };
        let asked_on = request["page"].as_str().map(str::to_owned);
        let password = password.map(Zeroizing::new);
        if let Some(password) = &password {
            request["password"] = password.as_str().into();
        }
        self.ask(request, move |me, reply| match reply {
            Err(error) if error == "guarded" => {
                *me.guarded.borrow_mut() = Some((id, want));
                me.state("guarded");
                me.ui(|ui| {
                    ui.set_error("".into());
                    ui.set_open(true);
                });
            }
            Err(_) if !me.is_open() => {
                let page = me.page.borrow().clone();
                me.open(page);
            }
            Err(error) => {
                me.ui(|ui| ui.set_password("".into()));
                me.error(&error);
            }
            Ok(reply) => {
                let text = |name: &str| reply[name].as_str().unwrap_or_default();
                match want {
                    Want::Fill | Want::Code => {
                        let page = me.page.borrow().clone();
                        me.close();
                        me.page.borrow_mut().take();
                        me.filled.set(Some(Instant::now()));
                        if let (Some(page), Some(address)) = (page, asked_on) {
                            let (user, secret) = match want {
                                Want::Code => ("", ""),
                                _ => (text("user"), text("password")),
                            };
                            page.fill(&address, user, secret, text("code"), false);
                        }
                        // Many sites ask for it on the next page.
                        if want == Want::Fill && me.copy_codes.get() && !text("code").is_empty() {
                            let _ = me.copy(text("code"));
                        }
                    }
                    Want::Edit => {
                        me.ui(|ui| ui.set_password("".into()));
                        let logins = me.logins.borrow();
                        let item = logins.iter().find(|l| l.id == id).cloned();
                        drop(logins);
                        if let Some(item) = item {
                            me.ui(|ui| ui.set_edit_name(item.name.as_str().into()));
                            me.show_form(Some(id), &item.kind, &reply, password);
                        }
                    }
                    Want::FillItem => {
                        let page = me.page.borrow().clone();
                        me.close();
                        me.filled.set(Some(Instant::now()));
                        if let (Some(page), Some(address)) = (page, asked_on) {
                            page.fill_item(&address, text("kind"), &reply["parts"]);
                        }
                    }
                    Want::View => {
                        me.ui(|ui| ui.set_password("".into()));
                        me.show_view(&id, &reply, password);
                    }
                    Want::Purge => me.show_trash(),
                    Want::Copy(_) => match me.copy(text("text")) {
                        Ok(()) => me.close(),
                        Err(error) => me.error(&format!("It was not copied: {error}")),
                    },
                }
            }
        });
    }

    /// Offer the logins of the page under one of its fields.
    pub fn suggest(self: &Rc<Self>, page: &Rc<Page>, field: Option<Field>) {
        self.close_hints();
        let just_filled = self.filled.get().is_some_and(|at| at.elapsed() < FILLED);
        let address = page.address().filter(|a| origin(a).is_some());
        let (Some(field), Some(address)) = (field, address) else {
            return;
        };
        if self.is_open() || just_filled {
            return;
        }
        let turn = self.hint_turn.get();
        self.hint_code.set(field.code);
        *self.hint_page.borrow_mut() = Some(page.clone());
        let me = Rc::downgrade(self);
        vault::ask(json!({ "do": "list", "page": address }), move |reply| {
            let Some(me) = me.upgrade().filter(|me| me.hint_turn.get() == turn) else {
                return;
            };
            match reply {
                Ok(reply) => {
                    let here = reply["here"].as_u64().unwrap_or(0) as usize;
                    let mut all = logins(&reply, here);
                    all.retain(|l| !field.code || l.has_code);
                    all.truncate(HINTS);
                    me.show_hints(field, all, false);
                }
                Err(error) if error == "locked" => {
                    let weak = Rc::downgrade(&me);
                    vault::ask(json!({ "do": "status" }), move |reply| {
                        // Without an account there is nothing to unlock.
                        let locked = reply.is_ok_and(|r| r["state"] == "locked");
                        if let Some(me) = weak.upgrade()
                            && locked
                            && me.hint_turn.get() == turn
                        {
                            me.show_hints(field, Vec::new(), true);
                        }
                    });
                }
                Err(_) => {}
            }
        });
    }

    fn show_hints(&self, field: Field, logins: Vec<Login>, locked: bool) {
        if logins.is_empty() && !locked {
            return;
        }
        let rows = logins.iter().map(|l| l.row(true));
        let mut rows: Vec<_> = rows.collect();
        if locked {
            rows.push(LoginItem {
                name: "Unlock Bitwarden".into(),
                here: true,
                ..Default::default()
            });
        }
        self.hint_rows.set_vec(rows);
        *self.hints.borrow_mut() = logins;
        self.hinted.set(Some(Instant::now()));
        self.ui(|ui| {
            ui.set_hint_x(field.x);
            ui.set_hint_y(field.y);
            ui.set_hint_width(field.width);
            ui.set_hint_height(field.height);
            ui.set_hint_hit(-1);
            ui.set_hint_open(true);
        });
    }

    pub fn close_hints(&self) {
        self.hint_turn.set(self.hint_turn.get() + 1);
        self.hint_page.borrow_mut().take();
        self.hints.borrow_mut().clear();
        self.ui(|ui| ui.set_hint_open(false));
    }

    fn take_hint(self: &Rc<Self>, row: usize) {
        if self.hinted.get().is_none_or(|at| at.elapsed() < SETTLE) {
            return;
        }
        let id = self.hints.borrow().get(row).map(|l| l.id.clone());
        let page = self.hint_page.borrow().clone();
        self.close_hints();
        match id {
            Some(id) => {
                *self.page.borrow_mut() = page;
                let code = self.hint_code.get();
                self.get(id, if code { Want::Code } else { Want::Fill }, None);
            }
            None => self.open(page),
        }
    }

    /// True if the key was for the suggestions. Typing goes on in the page.
    pub fn hint_key(self: &Rc<Self>, text: &str) -> bool {
        if !self.ui(|ui| ui.get_hint_open()).unwrap_or(false) {
            return false;
        }
        let is = |key: Key| text.starts_with(char::from(key));
        let hit = self.ui(|ui| ui.get_hint_hit()).unwrap_or(-1);
        let count = self.hint_rows.row_count() as i32;
        if is(Key::DownArrow) || is(Key::UpArrow) {
            let to = match (is(Key::DownArrow), hit) {
                (true, _) => (hit + 1) % count,
                (false, ..=0) => count - 1,
                (false, _) => hit - 1,
            };
            self.ui(|ui| ui.set_hint_hit(to));
            return true;
        }
        if is(Key::Return) && hit >= 0 {
            // The panel cannot take the keyboard during a key press.
            let me = Rc::downgrade(self);
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(me) = me.upgrade() {
                    me.take_hint(hit as usize);
                }
            });
            return true;
        }
        let modifier = [Key::Shift, Key::Control, Key::Alt].into_iter().any(is);
        if !modifier {
            self.close_hints();
        }
        is(Key::Escape)
    }

    fn never_saved(&self) -> Vec<String> {
        crate::store::load_json(&self.never).unwrap_or_default()
    }

    /// A form was sent with a name and password: offer to keep them.
    pub fn offer(self: &Rc<Self>, page: &Rc<Page>, used: Used) {
        let address = page.address().unwrap_or_default();
        let Some(site) = origin(&address) else {
            return;
        };
        if self.never_saved().contains(&site) {
            return;
        }
        let request = json!({
            "do": "check", "page": address, "user": used.user, "secret": used.secret.as_str(),
        });
        let (me, page) = (Rc::downgrade(self), page.clone());
        vault::ask(request, move |reply| {
            let Some((me, reply)) = me.upgrade().zip(reply.ok()) else {
                return;
            };
            if reply["offer"] != true {
                return;
            }
            let host = site.split("://").last().unwrap_or_default();
            let host = host.strip_prefix("www.").unwrap_or(host);
            let old = &reply["login"];
            let mut save = json!({
                "do": "save", "id": null, "name": host, "user": used.user,
                "secret": used.secret.as_str(), "page": address,
            });
            let (title, text) = if old.is_object() {
                for part in ["id", "name", "user"] {
                    save[part] = old[part].clone();
                }
                let name = old["name"].as_str().unwrap_or_default();
                ("Update the password?", name.to_owned())
            } else {
                ("Save this login?", host.to_owned())
            };
            let user = save["user"].as_str().unwrap_or_default();
            let text = if user.is_empty() {
                text
            } else {
                format!("{user} on {text}")
            };
            me.ui(|ui| {
                ui.set_offer_title(title.into());
                ui.set_offer_text(text.into());
                ui.set_offer_yes(if old.is_object() { "Update" } else { "Save" }.into());
                ui.set_offer_error("".into());
                ui.set_offer_open(true);
            });
            *me.offered.borrow_mut() = Some((page, save));
            me.offer_saving.set(false);
            let weak = Rc::downgrade(&me);
            me.offer_left
                .start(TimerMode::SingleShot, OFFERED, move || {
                    if let Some(me) = weak.upgrade() {
                        me.drop_offer();
                    }
                });
        });
    }

    pub fn drop_offer(&self) {
        self.offer_left.stop();
        self.offer_saving.set(false);
        self.offered.borrow_mut().take();
        self.ui(|ui| ui.set_offer_open(false));
    }

    fn never_offer(&self) {
        let site = self.offered.borrow().as_ref().and_then(|(page, save)| {
            let address = save["page"].as_str().map(str::to_owned);
            origin(&address.or_else(|| page.address())?)
        });
        if let Some(site) = site {
            let mut all = self.never_saved();
            all.push(site);
            let text = serde_json::Value::from(all).to_string();
            if let Err(error) = crate::store::save_bytes(&self.never, text.as_bytes()) {
                eprintln!("breadweb: the list of sites was not written: {error}");
            }
        }
        self.drop_offer();
    }

    fn accept_offer(self: &Rc<Self>) {
        if self.offer_saving.replace(true) {
            return;
        }
        self.offer_left.stop();
        let Some((page, save)) = self.offered.borrow().clone() else {
            self.offer_saving.set(false);
            return;
        };
        let me = Rc::downgrade(self);
        vault::ask(save.clone(), move |reply| {
            let Some(me) = me.upgrade() else {
                return;
            };
            me.offer_saving.set(false);
            match reply {
                Ok(_) => me.drop_offer(),
                // The panel asks for the master password, and goes on.
                Err(error) if error == "guarded" => {
                    me.drop_offer();
                    me.close();
                    *me.page.borrow_mut() = Some(page);
                    *me.saving.borrow_mut() = Some(save);
                    me.made.set(false);
                    me.ui(|ui| {
                        ui.set_error("".into());
                        ui.set_open(true);
                    });
                    me.state("guarded");
                }
                Err(error) => {
                    me.ui(|ui| ui.set_offer_error(error.into()));
                }
            }
        });
    }

    /// True if the key answers the offer.
    pub fn offer_key(self: &Rc<Self>, text: &str, shift: bool, control: bool) -> bool {
        let answers = control && shift && text.eq_ignore_ascii_case("s");
        if answers && self.offered.borrow().is_some() {
            self.accept_offer();
            return true;
        }
        false
    }

    /// Copy, so that clipboard histories leave it out. It goes when the program
    /// that holds it does, and that ends by itself if something else is copied.
    fn copy(self: &Rc<Self>, text: &str) -> std::io::Result<()> {
        self.clear_clipboard();
        let mut child = Command::new("wl-copy")
            .args([
                "--sensitive",
                "--foreground",
                "--type",
                "text/plain;charset=utf-8",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(text.as_bytes())?;
        }
        *self.clipboard.borrow_mut() = Some(child);
        let me = Rc::downgrade(self);
        self.clearing.start(TimerMode::SingleShot, COPIED, move || {
            if let Some(me) = me.upgrade() {
                me.clear_clipboard();
            }
        });
        Ok(())
    }

    pub fn clear_clipboard(&self) {
        if let Some(mut child) = self.clipboard.borrow_mut().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// True if the key was for the panel.
    pub fn key(self: &Rc<Self>, text: &str, shift: bool, control: bool) -> bool {
        let is = |key: Key| text.starts_with(char::from(key));
        let state = self.ui(|ui| ui.get_state()).unwrap_or_default();
        if is(Key::Escape) {
            if state == "item" {
                self.forget_form();
                self.ui(|ui| ui.set_error("".into()));
                self.state("open");
            } else if state == "edit" {
                self.ui(|ui| {
                    ui.set_error("".into());
                    ui.set_edit_secret("".into());
                });
                self.state("open");
            } else if state == "view" {
                self.leave_view();
            } else if state == "trash" {
                self.leave_trash();
            } else if state == "pin" {
                self.leave_pin();
            } else {
                self.close();
            }
            return true;
        }
        if matches!(state.as_str(), "view" | "trash") && is(Key::Return) && self.on_button() {
            return false;
        }
        if state == "trash" {
            let hit = self.ui(|ui| ui.get_trash_hit()).unwrap_or(0).max(0) as usize;
            let count = self.trash.row_count();
            if is(Key::Return) {
                self.restore();
            } else if count > 0 && (is(Key::UpArrow) || is(Key::DownArrow)) {
                let step = if is(Key::UpArrow) { count - 1 } else { 1 };
                self.ui(|ui| {
                    ui.set_trash_hit(((hit + step) % count) as i32);
                    ui.set_armed(false);
                });
            } else if is(Key::Delete) {
                self.purge();
            } else {
                return control;
            }
            return true;
        }
        if state == "view" {
            let part = self.ui(|ui| ui.get_part()).unwrap_or(0).max(0) as usize;
            let count = self.parts.row_count();
            if is(Key::Return) {
                self.copy_part(part);
            } else if count > 0 && (is(Key::UpArrow) || is(Key::DownArrow)) {
                let step = if is(Key::UpArrow) { count - 1 } else { 1 };
                self.ui(|ui| {
                    ui.set_part(((part + step) % count) as i32);
                    ui.set_armed(false);
                });
            } else if is(Key::Delete) {
                self.delete();
            } else if control && !shift && text.eq_ignore_ascii_case("d") {
                self.favour_viewed();
            } else {
                return control;
            }
            return true;
        }
        if state == "edit" && control && !shift && text.eq_ignore_ascii_case("g") {
            self.generate();
            return true;
        }
        if is(Key::Return) && !control && self.on_button() {
            return false;
        }
        // Notes have lines, so there Enter makes one.
        let in_notes = state == "item" && self.ui(|ui| ui.get_in_notes()).unwrap_or(false);
        if is(Key::Return) && in_notes && !control {
            return false;
        }
        if is(Key::Return) && state != "open" {
            self.submit();
            return true;
        }
        if state != "open" {
            return false;
        }
        let hit = self.ui(|ui| ui.get_hit()).unwrap_or(0).max(0) as usize;
        let count = self.found.borrow().len();
        if is(Key::Return) && control {
            let kind = self.kind(hit).unwrap_or_default();
            if matches!(kind.as_str(), "card" | "identity") {
                self.want(hit, Want::FillItem);
            }
            return true;
        }
        if is(Key::Return) {
            self.pick(hit);
            return true;
        }
        if count > 0 && (is(Key::UpArrow) || is(Key::DownArrow)) {
            let step = if is(Key::UpArrow) { count - 1 } else { 1 };
            self.ui(|ui| ui.set_hit(((hit + step) % count) as i32));
            return true;
        }
        if control && !shift {
            match text.to_ascii_lowercase().as_str() {
                "i" => {
                    self.want(hit, Want::View);
                    return true;
                }
                "d" => {
                    let found = self.found.borrow().get(hit).copied();
                    let id = found.map(|i| self.logins.borrow()[i].id.clone());
                    if let Some(id) = id {
                        self.favour(id);
                    }
                    return true;
                }
                "e" if self.kind(hit).is_some_and(|k| k != "login") => {
                    self.later(move |me| me.want(hit, Want::Edit));
                    return true;
                }
                key @ ("n" | "e") => {
                    let row = (key == "e").then_some(hit);
                    self.later(move |me| me.compose(row));
                    return true;
                }
                _ => {}
            }
            let part = match text.to_ascii_lowercase().as_str() {
                "u" => "user",
                "p" => "password",
                "o" => "code",
                _ => return false,
            };
            self.want(hit, Want::Copy(part));
            return true;
        }
        false
    }
}

/// How far a name is from what was typed, which is in lower case.
fn distance(name: &str, typed: &str) -> u8 {
    let name = name.to_lowercase();
    if typed.is_empty() || name == typed {
        0
    } else if name.starts_with(typed) {
        1
    } else if name.split_whitespace().any(|word| word.starts_with(typed)) {
        2
    } else {
        3
    }
}

fn logins(reply: &Value, most: usize) -> Vec<Login> {
    let text = |l: &Value, name: &str| l[name].as_str().unwrap_or_default().to_owned();
    let all = reply["logins"].as_array().into_iter().flatten().take(most);
    all.map(|l| {
        let (name, user) = (text(l, "name"), text(l, "user"));
        let site = crate::words::short(&text(l, "site")).to_owned();
        let (kind, folder) = (text(l, "kind"), text(l, "folder"));
        Login {
            words: format!("{name} {user} {site} {kind} {folder}").to_lowercase(),
            kind,
            id: text(l, "id"),
            has_code: l["has_code"] == true,
            favourite: l["favourite"] == true,
            name,
            user,
            site,
        }
    })
    .collect()
}

impl Drop for Passwords {
    fn drop(&mut self) {
        self.clear_clipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::distance;

    #[test]
    fn closer_names_come_first() {
        let mut names = ["Site 177", "My site 77", "Site 770", "Site 77"];
        names.sort_by_key(|name| distance(name, "site 77"));
        assert_eq!(names[..2], ["Site 77", "Site 770"]);
        assert_eq!(distance("Anything", ""), 0);
    }
}
