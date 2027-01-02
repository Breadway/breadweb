//! The window around the pages: spaces, tabs, and what the keys do.
//!
//! Nothing here may stay borrowed while CEF is called, because CEF can call
//! back at once.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use cef::{RequestContext, RequestContextSettings, request_context_create_context};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel, platform::Key};

use crate::{
    BrowserItem, Hit, Icons, Keyboard, Library, MainWindow, MenuItem, SaveItem, SettingItem,
    SpaceItem, TabItem, Theme,
    browse::{Bookmark, Bookmarks, History, Visit},
    downloads::{Download, Downloads},
    gpu::Gpu,
    history::Searches,
    passkey::PasskeyFlow,
    passwords::Passwords,
    question::Typed,
    saves::{self, How, Save},
    settings::Settings,
    state::{ClosedTab, Id, State},
    web::{self, Event, Listener, Page},
    words::{self, Action},
};

/// What a line under the address field does.
#[derive(Clone, PartialEq)]
enum Choice {
    Go(String),
    Show(Id),
}

#[derive(Clone)]
enum LibraryChoice {
    Open(String),
    Path(PathBuf),
}

struct PendingLogins {
    name: String,
    icon: String,
    own_logins: bool,
}

enum RemovedEntry {
    Bookmark(usize, Bookmark),
    Visit(usize, Visit),
    Download(usize, Download),
}

/// What a tab's right-click menu can do.
#[derive(Clone)]
enum TabAction {
    Essentials,
    Reload,
    Duplicate,
    Copy(String),
    Unload,
    UnloadOthers,
    MuteSite,
    AdsHere,
    Close,
    CloseOthers,
}

struct ClosingTabs {
    keep: Id,
    waiting: Option<Id>,
    remaining: VecDeque<Id>,
}

/// Which browser context keeps a transfer's cookies and cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CacheContext {
    Shared,
    Space(Id),
}

/// Where a page lived when it was opened, kept by its listener after it leaves.
#[derive(Clone, Copy, Debug)]
struct SaveOrigin {
    space: Id,
    private: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct PendingCaches {
    #[serde(default)]
    shared: bool,
    #[serde(default)]
    spaces: Vec<Id>,
}

fn save_origin(space: (Id, bool, bool)) -> SaveOrigin {
    SaveOrigin {
        space: space.0,
        private: space.2,
    }
}

fn resumed() -> bool {
    std::env::var_os("KNEAD_RESUME").is_some_and(|value| value == "1")
}

/// Only shared and non-private context keys are safe to keep on disk.
fn pending_cache_file(
    pending: &HashSet<CacheContext>,
    space: impl Fn(Id) -> Option<(bool, bool)>,
) -> PendingCaches {
    let shared = pending.contains(&CacheContext::Shared);
    let spaces = pending
        .iter()
        .filter_map(|key| match key {
            CacheContext::Shared => None,
            CacheContext::Space(id)
                if space(*id).is_some_and(|(own_logins, private)| own_logins && !private) =>
            {
                Some(*id)
            }
            CacheContext::Space(_) => None,
        })
        .collect();
    PendingCaches { shared, spaces }
}

pub struct Shell {
    window: slint::Weak<MainWindow>,
    gpu: OnceCell<Rc<Gpu>>,
    profile: PathBuf,
    state: RefCell<State>,
    /// The last state written to disk, so unchanged state is not saved twice.
    saved: RefCell<Option<State>>,
    /// The public space shown before the private one.
    last_public: Cell<Option<Id>>,
    /// The tabs that have been opened since the start.
    pages: RefCell<HashMap<Id, Rc<Page>>>,
    /// Where the spaces with their own logins keep them.
    logins: RefCell<HashMap<Id, RequestContext>>,
    shown: Cell<Option<Id>>,
    unload_queue: RefCell<VecDeque<Id>>,
    unload_waiting: Cell<Option<Id>>,
    pending_logins: RefCell<Option<PendingLogins>>,
    closing_tabs: RefCell<Option<ClosingTabs>>,
    choices: RefCell<Vec<Choice>>,
    choice: Cell<usize>,
    /// What is typed is for a new tab, not the one that is shown.
    for_new_tab: Cell<bool>,
    /// The space that is being edited, if it is not a new one.
    editing: Cell<Option<Id>>,
    /// Where to return if a freshly made private space is left empty.
    new_private_from: Cell<Option<Id>>,
    saving: Timer,
    /// What the sidebar shows. Rows stay the same ones, so that they can move.
    pinned: Rc<VecModel<TabItem>>,
    tabs: Rc<VecModel<TabItem>>,
    spaces: Rc<VecModel<SpaceItem>>,
    /// The space whose tabs those are, and its place.
    listed: Cell<Option<(Id, usize)>>,
    sweeping: Timer,
    hits: Rc<VecModel<Hit>>,
    /// The question that is on screen.
    asked: Cell<Option<u64>>,
    /// Whether the sidebar was there before fullscreen, while that lasts.
    before_fullscreen: Cell<Option<bool>>,
    /// A new search has not gone to its first match yet.
    find_first: Cell<bool>,
    /// The page asked for it, and not the user.
    page_fullscreen: Cell<bool>,
    /// The lines of the right-click menu, and the tab it is for.
    menu: RefCell<(Id, Vec<web::Line>)>,
    tab_menu: RefCell<Option<(Id, Vec<TabAction>)>>,
    menu_rows: Rc<VecModel<MenuItem>>,
    passwords: Rc<Passwords>,
    passkeys: Rc<PasskeyFlow>,
    /// Searches the user made, newest first.
    searches: RefCell<Searches>,
    history: RefCell<History>,
    bookmarks: RefCell<Bookmarks>,
    downloads: RefCell<Downloads>,
    settings: RefCell<Settings>,
    /// Zoom while a private space is open. Never saved to disk.
    private_zooms: RefCell<HashMap<String, f64>>,
    library_rows: Rc<VecModel<BrowserItem>>,
    setting_rows: Rc<VecModel<SettingItem>>,
    library_choices: RefCell<Vec<LibraryChoice>>,
    library_undo: RefCell<Option<RemovedEntry>>,
    /// Search suggestions from Google for the text in the address field.
    suggestions: RefCell<Vec<String>>,
    suggest_text: RefCell<String>,
    suggest_turn: Cell<u64>,
    suggest_pending: Cell<u32>,
    suggest_timer: Timer,
    suggest_poll: Timer,
    /// Tabs that are making sound.
    playing: RefCell<HashSet<Id>>,
    /// Favicons by tab, and the ones still being looked for.
    favicons: RefCell<HashMap<Id, slint::Image>>,
    icon_candidates: RefCell<HashMap<Id, Vec<String>>>,
    icon_cache: RefCell<HashMap<String, slint::Image>>,
    icon_waiting: RefCell<HashSet<String>>,
    icon_failed: RefCell<HashSet<String>>,
    icon_timer: Timer,
    /// The newest is first.
    saves: RefCell<Vec<Save>>,
    /// The ones from private spaces, with the space each came from.
    private_saves: RefCell<HashMap<PathBuf, Id>>,
    /// Records cleared while the transfer kept going.
    forgotten_saves: RefCell<HashSet<PathBuf>>,
    /// Contexts of transfers that have not finished yet.
    active_transfers: RefCell<HashSet<PathBuf>>,
    /// Cache clears waiting for the last transfer of a context to end.
    pending_caches: RefCell<HashSet<CacheContext>>,
    save_rows: Rc<VecModel<SaveItem>>,
    said: Timer,
}

/// The state to open, and the state that was on disk before it. A loaded
/// state that drops tabs at a normal startup differs from the disk copy, so
/// the first save writes the kept tabs and a later crash cannot bring back
/// the ones that were closed.
fn reopened_state(mut state: State, reopen_tabs: bool, resumed: bool) -> (State, Option<State>) {
    let saved = Some(state.clone());
    state.for_reopen(reopen_tabs, resumed);
    (state, saved)
}

impl Shell {
    pub fn new(window: &MainWindow, profile: PathBuf) -> anyhow::Result<Rc<Self>> {
        let settings = Settings::load(&profile);
        let file = profile.join("spaces.json");
        let (state, saved_state) = match State::load(&file) {
            Ok(Some(state)) => {
                forget_removed_spaces(&profile, &state);
                reopened_state(state, settings.reopen_tabs, resumed())
            }
            Ok(None) => {
                let mut state = State::default();
                state.add_tab("https://bos.breadway.dev", None, true);
                (state, None)
            }
            Err(error) => {
                let kept = crate::store::broken_path(&file);
                eprintln!(
                    "breadweb: spaces.json: {error}. It is kept as {}",
                    kept.display()
                );
                std::fs::rename(&file, &kept)?;
                (State::default(), None)
            }
        };
        let last_public = Cell::new(if state.space().private {
            None
        } else {
            Some(state.active)
        });
        window.set_sidebar_width(state.sidebar_width.clamp(180.0, 480.0));
        window.set_essential_cols(essential_columns(state.sidebar_width));
        window.set_sidebar(state.sidebar_open);
        let passwords = Passwords::new(window, &profile);
        let passkeys = PasskeyFlow::new(window, &passwords);
        let searches = Searches::load(&profile);
        let history = History::load(&profile);
        let bookmarks = Bookmarks::load(&profile);
        let downloads = Downloads::load(&profile);
        let pending_file =
            crate::store::load_json::<PendingCaches>(&profile.join("pending-cache.json"))
                .unwrap_or_default();
        let mut pending_caches = HashSet::new();
        if pending_file.shared {
            pending_caches.insert(CacheContext::Shared);
        }
        for space in pending_file.spaces {
            pending_caches.insert(CacheContext::Space(space));
        }
        let shell = Rc::new(Self {
            window: window.as_weak(),
            gpu: OnceCell::new(),
            profile,
            state: RefCell::new(state),
            saved: RefCell::new(saved_state),
            last_public,
            pages: RefCell::default(),
            logins: RefCell::default(),
            shown: Cell::default(),
            unload_queue: RefCell::default(),
            unload_waiting: Cell::default(),
            pending_logins: RefCell::default(),
            choices: RefCell::default(),
            choice: Cell::default(),
            for_new_tab: Cell::default(),
            editing: Cell::default(),
            new_private_from: Cell::default(),
            closing_tabs: RefCell::default(),
            saving: Timer::default(),
            pinned: Rc::default(),
            tabs: Rc::default(),
            spaces: Rc::default(),
            listed: Cell::default(),
            sweeping: Timer::default(),
            hits: Rc::default(),
            asked: Cell::default(),
            before_fullscreen: Cell::default(),
            page_fullscreen: Cell::default(),
            menu: RefCell::default(),
            tab_menu: RefCell::default(),
            menu_rows: Rc::default(),
            passwords,
            passkeys,
            searches: RefCell::new(searches),
            history: RefCell::new(history),
            bookmarks: RefCell::new(bookmarks),
            downloads: RefCell::new(downloads),
            settings: RefCell::new(settings),
            private_zooms: RefCell::default(),
            library_rows: Rc::default(),
            setting_rows: Rc::default(),
            library_choices: RefCell::default(),
            library_undo: RefCell::default(),
            suggestions: RefCell::default(),
            suggest_text: RefCell::default(),
            suggest_turn: Cell::default(),
            suggest_pending: Cell::default(),
            suggest_timer: Timer::default(),
            suggest_poll: Timer::default(),
            playing: RefCell::default(),
            favicons: RefCell::default(),
            icon_candidates: RefCell::default(),
            icon_cache: RefCell::default(),
            icon_waiting: RefCell::default(),
            icon_failed: RefCell::default(),
            icon_timer: Timer::default(),
            saves: RefCell::default(),
            private_saves: RefCell::default(),
            forgotten_saves: RefCell::default(),
            active_transfers: RefCell::default(),
            pending_caches: RefCell::new(pending_caches),
            save_rows: Rc::default(),
            said: Timer::default(),
            find_first: Cell::default(),
        });
        window.set_menu_items(shell.menu_rows.clone().into());
        window.set_saves(shell.save_rows.clone().into());
        window.set_hits(shell.hits.clone().into());
        window.set_pinned(shell.pinned.clone().into());
        window.set_tabs(shell.tabs.clone().into());
        window.set_spaces(shell.spaces.clone().into());
        let library = window.global::<Library>();
        library.set_items(shell.library_rows.clone().into());
        library.set_settings(shell.setting_rows.clone().into());
        shell.apply_settings();
        shell.connect(window);
        shell.start_pending_caches();
        shell.refresh();
        Ok(shell)
    }

    fn connect(self: &Rc<Self>, window: &MainWindow) {
        macro_rules! on {
            ($event:ident, |$shell:ident $(, $arg:ident)*| $do:expr) => {{
                let $shell = Rc::downgrade(self);
                window.$event(move |$($arg),*| {
                    if let Some($shell) = $shell.upgrade() {
                        $do;
                    }
                });
            }};
        }
        on!(on_go_back, |shell| shell.act(Action::Back));
        on!(on_go_forward, |shell| shell.act(Action::Forward));
        on!(on_reload, |shell| shell.act(Action::Reload));
        on!(on_stop_loading, |shell| shell.act(Action::Stop));
        on!(on_new_tab, |shell| shell.act(Action::NewTab));
        on!(on_edit_address, |shell| shell.act(Action::Address));
        on!(on_new_space, |shell| shell.act(Action::NewSpace));
        on!(on_sidebar_resized, |shell, width, done| shell
            .sidebar_resized(width, done));
        on!(on_sidebar_toggled, |shell| shell.sidebar_toggled());
        on!(on_space_moved, |shell, from, to| shell
            .move_space(from as usize, to as usize));
        on!(on_tab_menu, |shell, id| shell.open_tab_menu(id));
        on!(on_tab_moved, |shell, from, to| shell
            .move_essential(from, to));
        on!(on_show_tab, |shell, id| shell.show_tab(id));
        on!(on_close_tab, |shell, id| shell.leave_tab(id));
        on!(on_question_answered, |shell, yes| shell.answer(yes));
        on!(on_show_space, |shell, id| shell.show_space(id));
        on!(on_edit_space, |shell, id| shell.edit(Some(id)));
        on!(on_ask_edited, |shell, text| shell.suggest(&text));
        on!(on_ask_chosen, |shell, i| shell.choose(i as usize));
        on!(on_ask_closed, |shell| {
            shell.close_panels();
            shell.abandon_empty_private();
        });
        on!(on_editor_icon_moved, |shell, by| shell.next_icon(by));
        on!(on_editor_saved, |shell| shell.save_space());
        on!(on_editor_deleted, |shell| shell.delete_space());
        on!(on_find_edited, |shell, text| shell.find(&text, true, false));
        on!(on_find_next, |shell, on| shell.act(Action::FindNext(on)));
        on!(on_menu_chosen, |shell, i| shell.choose_line(i as usize));
        on!(on_menu_closed, |shell| shell.close_menu());
        on!(on_save_opened, |shell, i| shell.open_save(i as usize));
        on!(on_save_folder, |shell, i| shell.show_save(i as usize));
        on!(on_save_dismissed, |shell, i| shell.dismiss_save(i as usize));
        on!(on_save_paused, |shell, i| shell
            .toggle_save_pause(i as usize));
        on!(on_find_closed, |shell| shell.close_find());
        on!(on_editor_closed, |shell| shell.close_panels());
        let lib = window.global::<Library>();
        {
            let shell = Rc::downgrade(self);
            lib.on_closed(move || {
                if let Some(shell) = shell.upgrade() {
                    shell.close_library();
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_mode_changed(move |mode: slint::SharedString| {
                if let Some(shell) = shell.upgrade() {
                    shell.library_mode(mode.as_str());
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_edited(move |_| {
                if let Some(shell) = shell.upgrade() {
                    if let Some(window) = shell.window.upgrade() {
                        window.global::<Library>().set_armed("".into());
                    }
                    shell.refresh_library();
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_chosen(move |i| {
                if let Some(shell) = shell.upgrade() {
                    shell.library_chosen(i.max(0) as usize);
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_chosen_new(move |i, background| {
                if let Some(shell) = shell.upgrade() {
                    shell.library_chosen_new(i.max(0) as usize, background);
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_removed(move |i| {
                if let Some(shell) = shell.upgrade() {
                    shell.library_removed(i.max(0) as usize);
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_cleared(move || {
                if let Some(shell) = shell.upgrade() {
                    shell.library_cleared();
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_undo(move || {
                if let Some(shell) = shell.upgrade() {
                    shell.undo_library_removal();
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_setting_chosen(move |i| {
                if let Some(shell) = shell.upgrade() {
                    shell.setting_chosen(i.max(0) as usize);
                }
            });
        }
        {
            let shell = Rc::downgrade(self);
            lib.on_section_changed(move |section| {
                if let Some(shell) = shell.upgrade() {
                    shell.show_section(section);
                }
            });
        }
        on!(on_open_settings, |shell| shell.act(Action::Settings));
        {
            let shell = Rc::downgrade(self);
            lib.on_toggle_bookmark(move || {
                if let Some(shell) = shell.upgrade() {
                    shell.toggle_bookmark();
                }
            });
        }
        let shell = Rc::downgrade(self);
        window.on_shortcut(move |text, m| {
            let shell = shell.upgrade();
            shell.is_some_and(|s| s.key(&text, m.shift, m.control, m.alt))
        });
    }

    /// Pages can be drawn from now on.
    pub fn start(self: &Rc<Self>, gpu: Gpu) {
        if self.gpu.set(Rc::new(gpu)).is_ok() {
            self.show();
            if let Some(window) = self.window.upgrade() {
                window.invoke_turn_list(-1.0);
            }
        }
    }

    pub fn page(&self) -> Option<Rc<Page>> {
        self.pages.borrow().get(&self.shown.get()?).cloned()
    }

    /// Wayland surface coordinates and Slint lengths are both logical pixels.
    pub fn file_target(&self, x: f64, y: f64) -> Option<(Rc<Page>, f32, f32)> {
        let window = self.window.upgrade()?;
        let x = x as f32 - window.get_page_left();
        let y = y as f32 - window.get_page_top();
        if !(0.0..window.get_page_width()).contains(&x)
            || !(0.0..window.get_page_height()).contains(&y)
            || window.get_ask_open()
            || window.get_editor_open()
            || window.get_menu_open()
            || window.get_question_open()
            || window.get_popup_open()
            || window.get_find_open()
            || self.passwords.is_open()
            || self.passkeys.is_open()
            || window.global::<Library>().get_open()
        {
            return None;
        }
        Some((self.page()?, x, y))
    }

    pub fn open(self: &Rc<Self>, url: &str) {
        self.state.borrow_mut().add_tab(url, None, true);
        self.show();
    }

    /// Open what another app asked for, which has no business in a private space.
    pub fn open_from_outside(self: &Rc<Self>, url: &str) {
        self.state.borrow_mut().show_public();
        self.close_panels();
        self.open(url);
    }

    /// Answers the desktop's search.
    pub fn answer_outside(self: &Rc<Self>, request: crate::serve::Request) -> serde_json::Value {
        use crate::serve::Request;
        use serde_json::json;
        match request {
            Request::Open { url } => {
                if web::origin(&url).is_none() {
                    return json!({ "error": "only web addresses can be opened" });
                }
                self.open_from_outside(&url);
                self.raise();
            }
            Request::Show { tab } => {
                let known = self.state.borrow().tab(tab).is_some();
                if !known || self.private(tab) {
                    return json!({ "error": "there is no such tab" });
                }
                self.show_tab(tab);
                self.raise();
            }
            Request::Pause { on } => {
                let private = self.private_saves.borrow();
                for save in self.saves.borrow().iter() {
                    let known = save.how == How::Running && !private.contains_key(&save.path);
                    if known && on {
                        web::pause_saving(&save.path);
                    } else if known {
                        web::resume_saving(&save.path);
                    }
                }
            }
            // The socket answers this one itself.
            Request::Follow => {}
            Request::Query { query, limit } => {
                let query = query.trim().to_lowercase();
                if query.is_empty() {
                    return json!({ "hits": [] });
                }
                let limit = limit.min(20);
                let mut hits = Vec::new();
                let mut seen = HashSet::new();
                let state = self.state.borrow();
                let spaces = state.spaces.iter().filter(|s| !s.private);
                for (space, tab) in spaces.flat_map(|s| s.tabs.iter().map(move |t| (s, t))) {
                    let text = format!("{} {}", tab.title, tab.url).to_lowercase();
                    if query.split_whitespace().all(|w| text.contains(w)) {
                        seen.insert(tab.url.clone());
                        hits.push(json!({
                            "kind": "tab", "tab": tab.id, "url": tab.url,
                            "title": name(&tab.title, &tab.url), "space": space.name,
                        }));
                    }
                }
                let marks = self.bookmarks.borrow().search(&query, limit);
                let visits = self.history.borrow().search(&query, limit);
                let marks = marks.into_iter().map(|b| ("bookmark", b.url, b.title));
                let visits = visits.into_iter().map(|v| ("history", v.url, v.title));
                for (kind, url, title) in marks.chain(visits) {
                    if seen.insert(url.clone()) {
                        hits.push(json!({
                            "kind": kind, "url": url, "title": name(&title, &url),
                        }));
                    }
                }
                hits.truncate(limit);
                return json!({ "hits": hits });
            }
        }
        json!({ "ok": true })
    }

    pub fn raise(&self) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(window) = self.window.upgrade() {
            window.window().with_winit_window(|w| w.focus_window());
        }
    }

    pub fn close_all(&self) {
        self.save_spaces();
        crate::browse::flush_history();
        let pages: Vec<_> = self.pages.borrow_mut().drain().collect();
        for (_, page) in pages {
            page.close_now();
        }
        web::close_leftovers();
        self.logins.borrow_mut().clear();
        self.private_zooms.borrow_mut().clear();
    }

    /// Show the tab that should be, opening it if it has not been yet.
    fn show(self: &Rc<Self>) {
        if let Some(window) = self.window.upgrade()
            && window.get_space_private() != self.state.borrow().space().private
        {
            self.close_find();
            window.set_find_text("".into());
        }
        let row = |w: &MainWindow| w.get_active_row();
        let old = self.window.upgrade().as_ref().map_or(-1, row);
        let from = self.refresh();
        let new = self.window.upgrade().as_ref().map_or(-1, row);
        let rise = if from == 0.0 && old >= 0 && new >= 0 {
            (new - old).signum() as f32
        } else {
            0.0
        };
        let Some(gpu) = self.gpu.get() else { return };
        let (tab, space) = {
            let state = self.state.borrow();
            let space = state.space();
            let tab = space.active.and_then(|id| state.tab(id)).cloned();
            (tab, (space.id, space.own_logins, space.private))
        };
        let id = tab.as_ref().map(|t| t.id);
        if self.shown.get() != id || self.page().is_none() {
            self.close_menu();
            self.passwords.close();
            self.close_find();
            self.end_page_fullscreen();
            let before = self.page();
            self.shown.set(id);
            let window = self.window.upgrade();
            if let Some(window) = &window {
                window.set_old_page(window.get_page());
                window.set_page(Default::default());
            }
            if let Some(page) = before {
                page.hide();
            }
            if let Some(tab) = tab {
                let ready = self.pages.borrow().get(&tab.id).cloned();
                let page = ready.unwrap_or_else(|| {
                    let mut logins = space.1.then(|| self.logins(space.0)).flatten();
                    let page = Page::open(
                        self.window.clone(),
                        gpu.clone(),
                        &tab.url,
                        logins.as_mut(),
                        space.2,
                        self.listener(tab.id, save_origin(space)),
                    );
                    self.pages.borrow_mut().insert(tab.id, page.clone());
                    page
                });
                page.show();
            }
            if let Some(window) = window {
                window.invoke_turn_page(from, rise);
            }
        }
        self.refresh();
        self.draw_saves();
    }

    fn listener(self: &Rc<Self>, id: Id, origin: SaveOrigin) -> Listener {
        let shell = Rc::downgrade(self);
        Rc::new(move |event| {
            let shell = shell.clone();
            // Later, when nothing is borrowed.
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(shell) = shell.upgrade() {
                    shell.heard(id, origin, event);
                }
            });
        })
    }

    fn logins(&self, space: Id) -> Option<RequestContext> {
        if let Some(logins) = self.logins.borrow().get(&space) {
            return Some(logins.clone());
        }
        let folder = self.profile.join(format!("space-{space}"));
        let private = {
            let state = self.state.borrow();
            state.spaces.iter().any(|s| s.id == space && s.private)
        };
        let settings = RequestContextSettings {
            // Without a folder, everything stays in memory.
            cache_path: if private { "" } else { folder.to_str()? }.into(),
            ..Default::default()
        };
        let logins = request_context_create_context(Some(&settings), None)?;
        self.logins.borrow_mut().insert(space, logins.clone());
        Some(logins)
    }

    fn heard(self: &Rc<Self>, id: Id, origin: SaveOrigin, event: Event) {
        match event {
            Event::Address(url) => {
                if self.shown.get() == Some(id) {
                    self.close_hints();
                }
                let moved = self.state.borrow().tab(id).is_some_and(|tab| {
                    !tab.url.is_empty()
                        && web::origin(&tab.url).is_some()
                        && web::origin(&tab.url) != web::origin(&url)
                });
                if moved {
                    self.favicons.borrow_mut().remove(&id);
                    self.icon_candidates.borrow_mut().remove(&id);
                }
                if let Some(tab) = self.state.borrow_mut().tab_mut(id) {
                    tab.url = url.clone();
                }
                if let Some(origin) = web::origin(&url)
                    && let Some(page) = self.pages.borrow().get(&id).cloned()
                {
                    let zoom = if self.private(id) {
                        self.private_zooms
                            .borrow()
                            .get(&origin)
                            .copied()
                            .unwrap_or(1.0)
                    } else {
                        self.settings.borrow().zoom(&origin)
                    };
                    page.set_zoom(zoom);
                }
                if self.shown.get() == Some(id) {
                    self.update_bookmarked();
                }
            }
            Event::Icons(urls) => {
                self.icon_candidates.borrow_mut().insert(id, urls);
                self.advance_icons(id);
            }
            Event::Zoomed(factor) => {
                let url = self.state.borrow().tab(id).map(|t| t.url.clone());
                if let Some(origin) = url.as_deref().and_then(web::origin) {
                    if self.private(id) {
                        self.private_zooms.borrow_mut().insert(origin, factor);
                    } else if let Err(error) = self.settings.borrow_mut().set_zoom(&origin, factor)
                    {
                        self.say(&error);
                    }
                }
            }
            Event::Audio(on) => {
                let mut playing = self.playing.borrow_mut();
                if on {
                    playing.insert(id);
                } else {
                    playing.remove(&id);
                }
                drop(playing);
            }
            Event::Title(title) => {
                let private = self.private(id);
                let mut state = self.state.borrow_mut();
                if let Some(tab) = state.tab_mut(id) {
                    if !private {
                        self.history.borrow_mut().retitle(&tab.url, &title);
                    }
                    tab.title = title;
                }
            }
            Event::Loading => {
                let muted = self.state.borrow().tab(id).is_some_and(|t| t.muted);
                if muted && let Some(page) = self.pages.borrow().get(&id).cloned() {
                    page.set_muted(true);
                }
                let finished = self
                    .pages
                    .borrow()
                    .get(&id)
                    .is_some_and(|page| !page.loading());
                if finished && !self.private(id) {
                    let tab = self
                        .state
                        .borrow()
                        .tab(id)
                        .map(|t| (t.url.clone(), t.title.clone()));
                    if let Some((url, title)) = tab {
                        self.history.borrow_mut().remember(&url, &title);
                    }
                    if let Some(window) = self.window.upgrade()
                        && window.global::<Library>().get_open()
                        && window.global::<Library>().get_mode() == "history"
                    {
                        self.refresh_library();
                    }
                }
            }
            Event::Open { url, show } => {
                self.state.borrow_mut().add_tab(&url, Some(id), show);
                return self.show();
            }
            Event::Popup { page, show } => {
                let tab = self
                    .state
                    .borrow_mut()
                    .add_tab("about:blank", Some(id), show);
                self.pages.borrow_mut().insert(tab, page.clone());
                page.set_private(origin.private);
                page.listen(self.listener(tab, origin));
                return self.show();
            }
            Event::Menu { x, y, lines } => {
                if self.shown.get() == Some(id) {
                    self.open_menu(id, x, y, lines);
                }
                return;
            }
            Event::Saving(save) => return self.saving(save, origin),
            Event::Passkey(message) => {
                let page = self.pages.borrow().get(&id).cloned();
                if let Some(page) = page {
                    self.passkeys.handle(&page, message);
                }
                return;
            }
            Event::Devtools { method, params } => {
                let page = self.pages.borrow().get(&id).cloned();
                if let Some(page) = page {
                    self.passkeys.devtools_event(&page, &method, params);
                }
                return;
            }
            Event::Copied(text) => {
                let window = self.window.upgrade();
                crate::clipboard::write(&text, window.as_ref());
                return;
            }
            Event::Used(used) => {
                let page = self.pages.borrow().get(&id).cloned();
                if let Some(page) = page
                    && self.settings.borrow().offer_logins
                {
                    self.passwords.offer(&page, used);
                }
                return;
            }
            Event::Field(field) => {
                let page = self.pages.borrow().get(&id).cloned();
                if self.shown.get() == Some(id)
                    && let Some(page) = page
                {
                    self.passwords.suggest(&page, field);
                }
                return;
            }
            Event::Found(which, count) => {
                if self.shown.get() == Some(id)
                    && let Some(window) = self.window.upgrade()
                {
                    window.set_find_which(which);
                    window.set_find_count(count);
                    // Chromium only marks the matches until it is asked to go on.
                    if count > 0 && which == 0 && self.find_first.replace(false) {
                        self.find(&window.get_find_text(), true, true);
                    }
                }
                return;
            }
            Event::Fullscreen(on) => {
                if self.shown.get() == Some(id) || !on {
                    self.page_fullscreen.set(on);
                    self.fullscreen(on);
                }
                return;
            }
            Event::Asks => {
                // One that was closed from the sidebar has to be seen to answer.
                let page = self.pages.borrow().get(&id).cloned();
                let hidden = self.shown.get() != Some(id);
                if hidden && page.is_some_and(|p| p.leaving() && p.question(|_| ()).is_some()) {
                    return self.show_tab(id);
                }
            }
            Event::Stayed => {
                if self.unload_waiting.get() == Some(id) {
                    self.unload_waiting.set(None);
                    if self.pending_logins.borrow().is_some() {
                        self.pending_logins.take();
                        self.unload_queue.borrow_mut().clear();
                        self.show();
                    } else {
                        self.next_unload();
                    }
                } else {
                    self.advance_bulk_close(id);
                }
            }
            Event::Notice(text) => self.say(&text),
            Event::Closed => {
                if self.unload_waiting.get() == Some(id) {
                    self.unload_waiting.set(None);
                    self.close_page(id);
                    let waiting_to_apply = self.pending_logins.borrow().is_some();
                    if !waiting_to_apply {
                        self.show();
                    }
                    self.next_unload();
                    return;
                }
                self.close_tab(id);
                self.advance_bulk_close(id);
                return;
            }
        }
        self.refresh();
    }

    fn show_tab(self: &Rc<Self>, id: Id) {
        self.state.borrow_mut().show_tab(id);
        self.close_panels();
        self.show();
    }

    fn show_space(self: &Rc<Self>, id: Id) {
        self.state.borrow_mut().active = id;
        self.close_panels();
        self.show();
    }

    fn close_tab(self: &Rc<Self>, id: Id) {
        let private = self.private(id);
        let (home, at) = self
            .state
            .borrow()
            .home_of(id)
            .map(|space| {
                let at = space
                    .tabs
                    .iter()
                    .position(|tab| tab.id == id)
                    .unwrap_or(usize::MAX);
                (space.id, at)
            })
            .unzip();
        let gone = self.state.borrow_mut().remove_tab(id);
        if private && let Some(home) = home {
            let empty = {
                let state = self.state.borrow();
                let mut all = state.spaces.iter();
                all.any(|s| s.id == home && s.tabs.is_empty())
            };
            // Its last tab takes its cookies and logins along.
            if empty {
                self.state.borrow_mut().remove_space(home);
                self.logins.borrow_mut().remove(&home);
                self.private_zooms.borrow_mut().clear();
                self.forget_private_saves(home);
            }
        } else if let (Some(home), Some(tab)) = (home, gone) {
            let mut state = self.state.borrow_mut();
            state.closed.push(ClosedTab {
                space: home,
                url: tab.url,
                pinned: tab.pinned,
                muted: tab.muted,
                at: at.unwrap_or(usize::MAX),
            });
            if state.closed.len() > 50 {
                state.closed.remove(0);
            }
        }
        self.close_page(id);
        self.show();
    }

    fn find(&self, text: &str, forward: bool, again: bool) {
        self.find_first.set(!again && !text.is_empty());
        if let Some(page) = self.page() {
            page.find(text, forward, again);
        }
    }

    fn open_menu(&self, tab: Id, x: i32, y: i32, lines: Vec<web::Line>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.tab_menu.borrow_mut().take();
        let rows = lines.iter().map(|l| MenuItem {
            label: l.label.as_str().into(),
            enabled: l.enabled,
            apart: l.apart,
        });
        self.menu_rows.set_vec(rows.collect::<Vec<_>>());
        *self.menu.borrow_mut() = (tab, lines);
        let (origin_x, origin_y) = page_origin(&window);
        window.set_menu_x(x as f32 + origin_x);
        window.set_menu_y(y as f32 + origin_y);
        window.set_menu_hit(-1);
        window.set_menu_open(true);
    }

    fn open_tab_menu(&self, id: Id) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let state = self.state.borrow();
        let Some(tab) = state.tab(id) else { return };
        let pinned = tab.pinned;
        let muted = tab.muted;
        let url = tab.url.clone();
        let space = state.space();
        let space_is_private = space.private;
        let active = space.active == Some(id);
        let width = window.get_sidebar_width();
        let across = essential_columns(width) as usize;
        let (origin_x, origin_y) = page_origin(&window);
        let x = origin_x + 8.0;
        let mut y = origin_y + 130.0;
        if pinned {
            let pinned_list: Vec<_> = space.order().into_iter().filter(|t| t.pinned).collect();
            if let Some(i) = pinned_list.iter().position(|t| t.id == id) {
                let row = i / across;
                y = origin_y + 90.0 + row as f32 * 58.0 + 26.0;
            }
        } else {
            let listed: Vec<_> = space.order().into_iter().filter(|t| !t.pinned).collect();
            let pinned_count = space.order().iter().filter(|t| t.pinned).count();
            let grid_h = if pinned_count > 0 {
                let rows = pinned_count.div_ceil(across);
                rows as f32 * 58.0 - 6.0 + 8.0
            } else {
                0.0
            };
            if let Some(i) = listed.iter().position(|t| t.id == id) {
                y = origin_y + 118.0 + grid_h + i as f32 * 38.0 + 12.0;
            }
        }
        let loaded = self.pages.borrow().contains_key(&id);
        let others_loaded = state
            .space()
            .tabs
            .iter()
            .any(|t| t.id != id && self.pages.borrow().contains_key(&t.id));
        let many_tabs = state.space().tabs.iter().any(|t| t.id != id && !t.pinned);
        drop(state);
        let has_url = !url.is_empty();
        let actions = vec![
            TabAction::Essentials,
            TabAction::Reload,
            TabAction::Duplicate,
            TabAction::Copy(url.clone()),
            TabAction::MuteSite,
            TabAction::AdsHere,
            TabAction::Unload,
            TabAction::UnloadOthers,
            TabAction::Close,
            TabAction::CloseOthers,
        ];
        let rows = vec![
            MenuItem {
                label: if pinned {
                    "Remove from Essentials"
                } else {
                    "Add to Essentials"
                }
                .into(),
                enabled: true,
                apart: false,
            },
            MenuItem {
                label: "Reload".into(),
                enabled: true,
                apart: true,
            },
            MenuItem {
                label: "Duplicate tab".into(),
                enabled: has_url,
                apart: false,
            },
            MenuItem {
                label: "Copy link".into(),
                enabled: has_url,
                apart: false,
            },
            MenuItem {
                label: if muted { "Unmute tab" } else { "Mute tab" }.into(),
                enabled: has_url,
                apart: true,
            },
            MenuItem {
                label: if space_is_private {
                    "Site ad exceptions unavailable in Private"
                } else if crate::adblock::active(&url) {
                    "Allow ads on this site"
                } else {
                    "Block ads on this site"
                }
                .into(),
                enabled: !space_is_private
                    && crate::adblock::enabled()
                    && web::origin(&url).is_some(),
                apart: false,
            },
            MenuItem {
                label: "Unload tab".into(),
                enabled: loaded && !active,
                apart: false,
            },
            MenuItem {
                label: "Unload other tabs".into(),
                enabled: others_loaded,
                apart: false,
            },
            MenuItem {
                label: "Close tab".into(),
                enabled: true,
                apart: false,
            },
            MenuItem {
                label: "Close other tabs".into(),
                enabled: many_tabs,
                apart: false,
            },
        ];
        self.menu_rows.set_vec(rows);
        *self.menu.borrow_mut() = (0, Vec::new());
        *self.tab_menu.borrow_mut() = Some((id, actions));
        window.set_menu_x(x.max(8.0));
        window.set_menu_y(y.max(8.0));
        window.set_menu_hit(-1);
        window.set_menu_open(true);
    }

    fn ask_unload(self: &Rc<Self>, ids: Vec<Id>) {
        {
            let mut queue = self.unload_queue.borrow_mut();
            for id in ids {
                if !queue.contains(&id) {
                    queue.push_back(id);
                }
            }
        }
        if self.unload_waiting.get().is_none() {
            self.next_unload();
        }
    }

    fn next_unload(self: &Rc<Self>) {
        loop {
            let Some(id) = self.unload_queue.borrow_mut().pop_front() else {
                if let Some(pending) = self.pending_logins.take() {
                    self.apply_space_edit(&pending.name, &pending.icon, pending.own_logins);
                    self.show();
                } else {
                    self.refresh();
                }
                return;
            };
            if !self.pages.borrow().contains_key(&id) || self.state.borrow().tab(id).is_none() {
                continue;
            }
            let page = self.pages.borrow().get(&id).cloned();
            self.unload_waiting.set(Some(id));
            if let Some(page) = page
                && (page.leaving() || page.leave())
            {
                return;
            }
            self.unload_waiting.set(None);
            self.unload_page(id);
        }
    }

    /// Lets go of the page, and keeps its tab and icon.
    fn unload_page(&self, id: Id) {
        self.playing.borrow_mut().remove(&id);
        let page = self.pages.borrow_mut().remove(&id);
        if let Some(page) = page {
            page.hide();
            page.close();
        }
        if self.shown.get() == Some(id) {
            self.shown.set(None);
        }
    }

    fn move_essential(self: &Rc<Self>, from: i32, to: i32) {
        let (from, to) = (from.max(0) as usize, to.max(0) as usize);
        {
            let mut state = self.state.borrow_mut();
            let space = state.space_mut();
            let (mut pinned, unpinned): (Vec<_>, Vec<_>) =
                space.tabs.drain(..).partition(|t| t.pinned);
            if from >= pinned.len() || to >= pinned.len() || from == to {
                pinned.extend(unpinned);
                space.tabs = pinned;
                return;
            }
            let moved = pinned.remove(from);
            pinned.insert(to, moved);
            pinned.extend(unpinned);
            space.tabs = pinned;
        }
        self.refresh();
    }

    fn tab_action(self: &Rc<Self>, id: Id, action: TabAction) {
        match action {
            TabAction::Essentials => {
                {
                    let mut state = self.state.borrow_mut();
                    if let Some(tab) = state.tab_mut(id) {
                        tab.pinned = !tab.pinned;
                    }
                }
                self.refresh();
            }
            TabAction::Reload => {
                let page = self.pages.borrow().get(&id).cloned();
                match page {
                    Some(page) => page.reload(),
                    None => self.show_tab(id),
                }
            }
            TabAction::Duplicate => {
                let url = self.state.borrow().tab(id).map(|t| t.url.clone());
                if let Some(url) = url.filter(|u| !u.is_empty()) {
                    self.state.borrow_mut().add_tab(&url, Some(id), true);
                    self.show();
                }
            }
            TabAction::Copy(url) => {
                let window = self.window.upgrade();
                crate::clipboard::write(&url, window.as_ref());
            }
            TabAction::Unload => {
                let active = self.state.borrow().space().active == Some(id);
                if !active && self.pages.borrow().contains_key(&id) {
                    self.ask_unload(vec![id]);
                }
            }
            TabAction::UnloadOthers => {
                let others: Vec<Id> = {
                    let state = self.state.borrow();
                    let pages = self.pages.borrow();
                    state
                        .space()
                        .tabs
                        .iter()
                        .map(|t| t.id)
                        .filter(|other| *other != id && pages.contains_key(other))
                        .collect()
                };
                self.show_tab(id);
                if !others.is_empty() {
                    self.ask_unload(others);
                }
            }
            TabAction::AdsHere => self.toggle_ads(id),
            TabAction::MuteSite => {
                let muted = {
                    let mut state = self.state.borrow_mut();
                    if let Some(tab) = state.tab_mut(id) {
                        tab.muted = !tab.muted;
                        tab.muted
                    } else {
                        false
                    }
                };
                let page = self.pages.borrow().get(&id).cloned();
                if let Some(page) = page {
                    page.set_muted(muted);
                }
                self.refresh();
            }
            TabAction::Close => self.leave_tab(id),
            TabAction::CloseOthers => {
                if self.closing_tabs.borrow().is_some() {
                    return;
                }
                let remaining = {
                    let state = self.state.borrow();
                    state
                        .space()
                        .tabs
                        .iter()
                        // Essentials are there to stay.
                        .filter(|t| t.id != id && !t.pinned)
                        .map(|t| t.id)
                        .collect()
                };
                self.closing_tabs.replace(Some(ClosingTabs {
                    keep: id,
                    waiting: None,
                    remaining,
                }));
                self.close_next_tab();
            }
        }
    }

    pub fn close_hints(&self) {
        self.passwords.close_hints();
    }

    fn close_menu(&self) {
        self.tab_menu.borrow_mut().take();
        if let Some(window) = self.window.upgrade() {
            window.set_menu_open(false);
        }
    }

    fn menu_line_count(&self) -> usize {
        if let Some((_, actions)) = self.tab_menu.borrow().as_ref() {
            return actions.len();
        }
        self.menu.borrow().1.len()
    }

    fn choose_line(self: &Rc<Self>, i: usize) {
        let picked = self.tab_menu.borrow_mut().take();
        if let Some((id, actions)) = picked {
            let enabled = self.menu_rows.row_data(i).is_some_and(|item| item.enabled);
            self.close_menu();
            if enabled && let Some(action) = actions.get(i).cloned() {
                self.tab_action(id, action);
            }
            return;
        }
        self.close_menu();
        let (tab, choice) = {
            let menu = self.menu.borrow();
            let line = menu.1.get(i).filter(|l| l.enabled);
            (menu.0, line.map(|l| l.choice.clone()))
        };
        match choice {
            None => {}
            Some(web::Choice::Open { url, show }) => {
                self.state.borrow_mut().add_tab(&url, Some(tab), show);
                self.show();
            }
            Some(web::Choice::Passwords) => self.act(Action::Passwords),
            Some(web::Choice::CopyText(text)) => {
                let window = self.window.upgrade();
                crate::clipboard::write(&text, window.as_ref());
            }
            Some(web::Choice::Note { text, link, url }) => {
                if self.private(tab) {
                    self.say("Notes are not saved from Private spaces");
                    return;
                }
                let page = self.pages.borrow().get(&tab).cloned();
                if let Some(page) = page.filter(|_| link) {
                    let shell = Rc::downgrade(self);
                    page.link_words(&url.clone(), move |words| {
                        if let Some(shell) = shell.upgrade() {
                            shell.keep_note(&text, &words, &url);
                        }
                    });
                } else {
                    let title = self.state.borrow().tab(tab).map(|t| t.title.clone());
                    self.keep_note(&text, &title.unwrap_or_default(), &url);
                }
            }
            Some(choice) => {
                let page = self.pages.borrow().get(&tab).cloned();
                if let Some(page) = page {
                    page.choose(choice);
                }
            }
        }
    }

    fn keep_note(&self, text: &str, title: &str, url: &str) {
        match crate::notes::keep(&crate::notes::body(text, title, url)) {
            Ok(()) => self.say("Saved to your notes"),
            Err(error) => self.say(&format!("The note was not saved: {error}")),
        }
    }

    /// Tell the user something for a moment.
    fn say(&self, text: &str) {
        if let Some(window) = self.window.upgrade() {
            window.set_said(text.into());
            window.set_saying(true);
        }
        let window = self.window.clone();
        self.said
            .start(TimerMode::SingleShot, Duration::from_secs(3), move || {
                if let Some(window) = window.upgrade() {
                    window.set_saying(false);
                }
            });
    }

    /// The next line that can be chosen, this way.
    fn step_menu(&self, window: &MainWindow, down: bool) {
        let menu = self.menu.borrow();
        let count = self.menu_line_count() as i32;
        if count == 0 {
            return;
        }
        let by = if down { 1 } else { -1 };
        let from = match window.get_menu_hit() {
            -1 if !down => count,
            hit => hit,
        };
        let is_tab_menu = self.tab_menu.borrow().is_some();
        let to = (1..=count)
            .map(|n| (from + n * by).rem_euclid(count))
            .find(|i| {
                if is_tab_menu {
                    self.menu_rows
                        .row_data(*i as usize)
                        .is_some_and(|item| item.enabled)
                } else {
                    menu.1.get(*i as usize).is_none_or(|l| l.enabled)
                }
            });
        window.set_menu_hit(to.unwrap_or(-1));
    }

    /// Whether what this tab does must not be written down.
    fn private(&self, tab: Id) -> bool {
        self.state.borrow().is_private(tab)
    }

    fn saving(self: &Rc<Self>, save: Save, origin: SaveOrigin) {
        let known = self.saves.borrow().iter().any(|s| s.path == save.path);
        if save.how == How::Running {
            self.active_transfers.borrow_mut().insert(save.path.clone());
        } else {
            self.finish_transfer(&save.path);
        }
        if origin.private
            && !self
                .state
                .borrow()
                .spaces
                .iter()
                .any(|s| s.id == origin.space)
        {
            if save.how == How::Running {
                // Its private space went away before this transfer was seen.
                self.finish_transfer(&save.path);
                web::stop_saving(&save.path);
            } else {
                self.private_saves.borrow_mut().remove(&save.path);
                self.forgotten_saves.borrow_mut().remove(&save.path);
                let had = self.saves.borrow().iter().any(|s| s.path == save.path);
                if had {
                    self.saves.borrow_mut().retain(|s| s.path != save.path);
                    self.draw_saves();
                    if self.window.upgrade().is_some_and(|w| {
                        let ui = w.global::<Library>();
                        ui.get_open() && ui.get_mode() == "downloads"
                    }) {
                        self.refresh_library();
                    }
                }
            }
            return;
        }
        {
            let mut private = self.private_saves.borrow_mut();
            if origin.private {
                // A private transfer can arrive already finished; keep it
                // private and off the public record regardless.
                private.insert(save.path.clone(), origin.space);
            } else {
                // The name may be free again after a private download.
                private.remove(&save.path);
            }
        }
        let owner = self.private_saves.borrow().get(&save.path).copied();
        if let Some(space) = owner
            && save.how != How::Running
            && !self.state.borrow().spaces.iter().any(|s| s.id == space)
        {
            // It finished after its private space was gone.
            self.private_saves.borrow_mut().remove(&save.path);
            self.forgotten_saves.borrow_mut().remove(&save.path);
            self.saves.borrow_mut().retain(|old| old.path != save.path);
            self.draw_saves();
            return;
        }
        let forgotten = self.forgotten_saves.borrow().contains(&save.path);
        if !known && forgotten {
            let fresh = save.how == How::Running && save.received == 0;
            if !fresh {
                if save.how != How::Running {
                    self.forgotten_saves.borrow_mut().remove(&save.path);
                    self.private_saves.borrow_mut().remove(&save.path);
                }
                return;
            }
            self.forgotten_saves.borrow_mut().remove(&save.path);
        }
        let forgotten = self.forgotten_saves.borrow().contains(&save.path);
        if !known && save.how == How::Failed {
            if !origin.private && owner.is_none() && !forgotten {
                // One that was cancelled is still told about once, as it stops.
                self.downloads.borrow_mut().update(&save);
            } else if owner.is_some() {
                self.private_saves.borrow_mut().remove(&save.path);
            }
            return;
        }
        if owner.is_none() && !forgotten {
            self.downloads.borrow_mut().update(&save);
        }
        let mut saves = self.saves.borrow_mut();
        match saves.iter_mut().find(|s| s.path == save.path) {
            Some(_) if forgotten && save.how != How::Running => {
                saves.retain(|s| s.path != save.path);
                drop(saves);
                self.forgotten_saves.borrow_mut().remove(&save.path);
                self.draw_saves();
                if self.window.upgrade().is_some_and(|w| {
                    let ui = w.global::<Library>();
                    ui.get_open() && ui.get_mode() == "downloads"
                }) {
                    self.refresh_library();
                }
                return;
            }
            Some(old) => *old = save,
            None => saves.insert(0, save),
        }
        drop(saves);
        self.draw_saves();
        if self.window.upgrade().is_some_and(|w| {
            let ui = w.global::<Library>();
            ui.get_open() && ui.get_mode() == "downloads"
        }) {
            self.refresh_library();
        }
    }

    fn cache_context(&self, context: CacheContext) -> Option<RequestContext> {
        match context {
            CacheContext::Shared => web::shared_context(),
            CacheContext::Space(id) => {
                if let Some(logins) = self.logins.borrow().get(&id).cloned() {
                    return Some(logins);
                }
                let exists = self
                    .state
                    .borrow()
                    .spaces
                    .iter()
                    .any(|s| s.id == id && s.own_logins);
                if exists { self.logins(id) } else { None }
            }
        }
    }

    fn finish_transfer(self: &Rc<Self>, path: &Path) {
        self.active_transfers.borrow_mut().remove(path);
        if self.active_transfers.borrow().is_empty() && !self.pending_caches.borrow().is_empty() {
            let shell = Rc::downgrade(self);
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(shell) = shell.upgrade() {
                    shell.flush_pending_caches();
                }
            });
        }
    }

    fn flush_pending_caches(&self) {
        if !self.active_transfers.borrow().is_empty() {
            return;
        }
        let keys: Vec<_> = self.pending_caches.borrow().iter().copied().collect();
        if keys.is_empty() {
            return;
        }
        for key in keys {
            if let Some(logins) = self.cache_context(key) {
                web::clear_cache(&logins);
                self.pending_caches.borrow_mut().remove(&key);
            } else if !self.cache_context_exists(key) {
                self.pending_caches.borrow_mut().remove(&key);
            }
        }
        self.save_pending_caches();
    }

    fn cache_context_exists(&self, context: CacheContext) -> bool {
        match context {
            CacheContext::Shared => true,
            CacheContext::Space(id) => {
                self.logins.borrow().contains_key(&id)
                    || self
                        .state
                        .borrow()
                        .spaces
                        .iter()
                        .any(|s| s.id == id && s.own_logins)
            }
        }
    }

    fn save_pending_caches(&self) {
        let file = {
            let state = self.state.borrow();
            let pending = self.pending_caches.borrow();
            pending_cache_file(&pending, |id| {
                state
                    .spaces
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| (s.own_logins, s.private))
            })
        };
        let path = self.profile.join("pending-cache.json");
        if !file.shared && file.spaces.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Err(error) = crate::store::save_json(&path, &file) {
            self.say(&format!("Could not save pending cache clear: {error}"));
        }
    }

    fn start_pending_caches(&self) {
        self.flush_pending_caches();
    }

    /// Downloads whose rows belong to the space that is showing now.
    fn visible_saves(&self) -> Vec<Save> {
        let state = self.state.borrow();
        let active = state.space();
        let private = self.private_saves.borrow();
        self.saves
            .borrow()
            .iter()
            .filter(|save| match private.get(&save.path) {
                Some(space) => *space == active.id,
                None => !active.private,
            })
            .take(4)
            .cloned()
            .collect()
    }

    fn clear_download_records(&self, selected: Option<&Path>) {
        let private = self.private_saves.borrow();
        let mut forgotten = self.forgotten_saves.borrow_mut();
        self.saves.borrow_mut().retain(|save| {
            if private.contains_key(&save.path) || selected.is_some_and(|path| path != save.path) {
                return true;
            }
            if save.how == How::Running {
                forgotten.insert(save.path.clone());
                return true;
            }
            false
        });
        drop(forgotten);
        drop(private);
        self.draw_saves();
    }

    fn forget_private_saves(&self, space: Id) {
        let mut private = self.private_saves.borrow_mut();
        self.saves.borrow_mut().retain(|save| {
            if private.get(&save.path) == Some(&space) && save.how != How::Running {
                private.remove(&save.path);
                self.forgotten_saves.borrow_mut().remove(&save.path);
                return false;
            }
            true
        });
    }

    /// Tell the desktop what is being downloaded.
    fn tell_saves(&self) {
        let private = self.private_saves.borrow();
        let saves = self.saves.borrow();
        let running = saves
            .iter()
            .filter(|s| s.how == How::Running && !private.contains_key(&s.path));
        let all: Vec<_> = running
            .map(|s| {
                serde_json::json!({
                    "name": s.name(), "received": s.received, "total": s.total,
                    "paused": s.paused, "note": s.note(),
                })
            })
            .collect();
        crate::serve::tell(&serde_json::json!({ "downloads": all }));
    }

    fn toggle_save_pause(&self, i: usize) {
        let save = self.visible_saves().get(i).cloned();
        if let Some(save) = save.filter(|s| s.how == How::Running) {
            if save.paused {
                crate::web::resume_saving(&save.path);
            } else {
                crate::web::pause_saving(&save.path);
            }
        }
    }

    fn draw_saves(&self) {
        self.tell_saves();
        let saves = self.visible_saves();
        let items = saves.into_iter().map(|s| SaveItem {
            name: s.name().into(),
            note: s.note().into(),
            progress: s.progress(),
            running: s.how == How::Running,
            done: s.how == How::Done,
            paused: s.paused,
        });
        let items: Vec<_> = items.collect();
        while self.save_rows.row_count() > items.len() {
            self.save_rows.remove(self.save_rows.row_count() - 1);
        }
        for (i, item) in items.into_iter().enumerate() {
            match self.save_rows.row_data(i) {
                None => self.save_rows.push(item),
                Some(old) if old != item => self.save_rows.set_row_data(i, item),
                Some(_) => {}
            }
        }
    }

    fn open_save(&self, i: usize) {
        if let Some(save) = self.visible_saves().get(i).filter(|s| s.how == How::Done) {
            saves::show(&save.path);
        }
    }

    fn show_save(&self, i: usize) {
        if let Some(folder) = self
            .visible_saves()
            .get(i)
            .and_then(|s| s.path.parent().map(Path::to_path_buf))
        {
            saves::show(&folder);
        }
    }

    /// Cancel or dismiss one row. Only cancel stops a running transfer.
    fn dismiss_save(&self, i: usize) {
        let Some(save) = self.visible_saves().get(i).cloned() else {
            return;
        };
        self.saves.borrow_mut().retain(|old| old.path != save.path);
        if save.how == How::Running {
            web::stop_saving(&save.path);
        } else {
            self.private_saves.borrow_mut().remove(&save.path);
        }
        self.draw_saves();
    }

    fn close_find(&self) {
        if let Some(window) = self.window.upgrade()
            && window.get_find_open()
        {
            window.set_find_open(false);
            if let Some(page) = self.page() {
                page.stop_finding();
            }
            window.invoke_focus_page();
        }
    }

    fn fullscreen(&self, on: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match (on, self.before_fullscreen.get()) {
            (true, None) => {
                self.before_fullscreen.set(Some(window.get_sidebar()));
                window.set_sidebar(false);
            }
            (false, Some(sidebar)) => {
                self.before_fullscreen.set(None);
                window.set_sidebar(sidebar);
            }
            _ => return,
        }
        window.window().set_fullscreen(on);
    }

    /// The page has to know when its fullscreen ends.
    fn end_page_fullscreen(&self) {
        if self.page_fullscreen.replace(false) {
            if let Some(page) = self.page() {
                page.leave_fullscreen();
            }
            self.fullscreen(false);
        }
    }

    /// Close a tab, if its page lets it.
    fn leave_tab(self: &Rc<Self>, id: Id) {
        if self
            .closing_tabs
            .borrow()
            .as_ref()
            .and_then(|batch| batch.waiting)
            == Some(id)
        {
            return;
        }
        let page = self.pages.borrow().get(&id).cloned();
        if !page.is_some_and(|p| p.leave()) {
            self.close_tab(id);
        }
    }

    fn close_next_tab(self: &Rc<Self>) {
        loop {
            let Some(mut batch) = self.closing_tabs.take() else {
                return;
            };
            let Some(id) = batch.remaining.pop_front() else {
                if self.state.borrow().tab(batch.keep).is_some() {
                    self.show_tab(batch.keep);
                }
                return;
            };
            if self.state.borrow().tab(id).is_none() {
                self.closing_tabs.replace(Some(batch));
                continue;
            }
            let page = self.pages.borrow().get(&id).cloned();
            batch.waiting = Some(id);
            self.closing_tabs.replace(Some(batch));
            if let Some(page) = page {
                // Chromium only asks a visible page about unsaved work.
                if self.shown.get() != Some(id) {
                    self.show_tab(id);
                }
                if page.leaving() || page.leave() {
                    return;
                }
            }
            self.close_tab(id);
        }
    }

    fn advance_bulk_close(self: &Rc<Self>, id: Id) {
        if self
            .closing_tabs
            .borrow()
            .as_ref()
            .and_then(|batch| batch.waiting)
            == Some(id)
        {
            // Let Chromium unwind the current browser's close callback first.
            let weak = Rc::downgrade(self);
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(shell) = weak.upgrade() {
                    shell.close_next_tab();
                }
            });
        }
    }

    fn answer(self: &Rc<Self>, yes: bool) {
        let (Some(window), Some(page), Some(id)) =
            (self.window.upgrade(), self.page(), self.asked.get())
        else {
            return;
        };
        let typed = yes.then(|| Typed {
            first: window.get_question_first().into(),
            second: window.get_question_second().into(),
        });
        window.set_question_second("".into());
        page.answer(id, typed);
    }

    /// Put the question of the page that is shown on screen, if it has one.
    fn show_question(&self, window: &MainWindow) {
        let page = self.page();
        let id = page.as_ref().and_then(|p| p.question(|q| q.id));
        if self.asked.replace(id) == id {
            return;
        }
        if let Some(page) = page {
            page.question(|q| {
                window.set_question_title(q.title.as_str().into());
                window.set_question_text(q.text.as_str().into());
                window.set_question_hint(q.first.unwrap_or_default().into());
                window.set_question_first(q.default.as_str().into());
                window.set_question_second("".into());
                window.set_question_password(q.password);
                window.set_question_yes(q.yes.into());
                window.set_question_no(q.no.into());
                window.set_question_careful(q.careful);
            });
        }
        window.set_question_open(id.is_some());
        if !self.passwords.is_open() && !window.get_ask_open() && !window.get_editor_open() {
            window.invoke_focus_page();
        }
    }

    fn close_page(&self, id: Id) {
        self.playing.borrow_mut().remove(&id);
        self.favicons.borrow_mut().remove(&id);
        self.icon_candidates.borrow_mut().remove(&id);
        let page = self.pages.borrow_mut().remove(&id);
        if let Some(page) = page {
            page.hide();
            // Nothing private goes on out of sight.
            if page.is_private() {
                page.close_now();
            } else {
                page.close();
            }
        }
        if self.shown.get() == Some(id) {
            self.shown.set(None);
        }
    }

    /// True if the key was for the window and not the page.
    fn key(self: &Rc<Self>, text: &str, shift: bool, control: bool, alt: bool) -> bool {
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let is = |key: Key| text.starts_with(char::from(key));
        if window.global::<Library>().get_open() && self.library_key(text, shift, control) {
            return true;
        }
        if self.passwords.is_open() && self.passwords.key(text, shift, control) {
            return true;
        }
        if self.passkeys.is_open() && self.passkeys.key(text, shift, control) {
            return true;
        }
        if self.passwords.offer_key(text, shift, control) {
            return true;
        }
        if self.passwords.hint_key(text) {
            return true;
        }
        if window.get_page_has_keys()
            && control
            && !alt
            && let Some(page) = self.page()
        {
            let key = text.to_ascii_lowercase();
            match key.as_str() {
                "v" => {
                    if shift {
                        page.paste_plain();
                    } else {
                        page.paste();
                    }
                    return true;
                }
                "c" if !shift => {
                    page.copy_selection(false);
                    return true;
                }
                "x" if !shift => {
                    page.copy_selection(true);
                    return true;
                }
                _ => {}
            }
        }
        let asking = window.get_ask_open();
        if window.get_question_open() && !asking && !window.get_editor_open() && is(Key::Escape) {
            self.answer(false);
            return true;
        }
        if window.get_menu_open() {
            if is(Key::Escape) {
                self.close_menu();
            } else if is(Key::Return) {
                self.choose_line(window.get_menu_hit().max(0) as usize);
            } else if is(Key::UpArrow) || is(Key::DownArrow) {
                self.step_menu(&window, is(Key::DownArrow));
            }
            return true;
        }
        if is(Key::Escape) && !asking && !window.get_editor_open() {
            if window.get_find_open() {
                self.close_find();
                return true;
            }
            if self.page_fullscreen.get() {
                self.end_page_fullscreen();
                return true;
            }
            if let Some(page) = self.page().filter(|p| p.loading()) {
                page.stop();
                return true;
            }
        }
        if asking || window.get_editor_open() {
            if is(Key::Escape) {
                self.close_panels();
                if asking {
                    self.abandon_empty_private();
                }
                return true;
            }
            if is(Key::Return) && asking {
                self.choose(self.choice.get());
                return true;
            }
            if is(Key::Return) && window.global::<Keyboard>().get_on_button() {
                return false;
            }
            if is(Key::Return) {
                self.save_space();
                return true;
            }
            let count = self.choices.borrow().len();
            if asking && count > 0 && (is(Key::UpArrow) || is(Key::DownArrow)) {
                let step = if is(Key::UpArrow) { count - 1 } else { 1 };
                self.choice.set((self.choice.get() + step) % count);
                window.set_hit(self.choice.get() as i32);
                return true;
            }
        }
        match words::shortcut(text, shift, control, alt) {
            Some(action) => {
                self.act(action);
                true
            }
            None => false,
        }
    }

    fn act(self: &Rc<Self>, action: Action) {
        let nth = |i: usize| {
            let state = self.state.borrow();
            state.space().order().get(i).map(|t| t.id)
        };
        let page = self.page();
        match action {
            Action::NewTab => self.ask(true),
            Action::Address => self.ask(page.is_none()),
            Action::CloseTab => {
                let shown = self.state.borrow().space().active;
                if let Some(id) = shown {
                    self.leave_tab(id);
                }
            }
            Action::ReopenTab => {
                let reopened = {
                    let mut state = self.state.borrow_mut();
                    let last = state.closed.pop();
                    if let Some(tab) = &last
                        && state
                            .reopen_tab(tab.space, tab.url.clone(), tab.pinned, tab.muted, tab.at)
                            .is_none()
                    {
                        state.add_tab(&tab.url, None, true);
                    }
                    last.is_some()
                };
                if reopened {
                    self.show();
                }
            }
            Action::Along(by) => {
                let to = self.state.borrow().along(by);
                if let Some(id) = to {
                    self.show_tab(id);
                }
            }
            Action::Tab(i) => {
                if let Some(id) = nth(i) {
                    self.show_tab(id);
                }
            }
            Action::LastTab => {
                let count = self.state.borrow().space().tabs.len();
                if let Some(id) = count.checked_sub(1).and_then(nth) {
                    self.show_tab(id);
                }
            }
            Action::Pin => {
                {
                    let mut state = self.state.borrow_mut();
                    let shown = state.space().active;
                    if let Some(tab) = shown.and_then(|id| state.tab_mut(id)) {
                        tab.pinned = !tab.pinned;
                    }
                }
                self.refresh();
            }
            Action::Reload => {
                if let Some(page) = page {
                    page.reload();
                }
            }
            Action::Stop => {
                if let Some(page) = page.filter(|p| p.loading()) {
                    page.stop();
                }
            }
            Action::ReloadHard => {
                if let Some(page) = page {
                    page.reload_hard();
                }
            }
            Action::OpenFile => {
                self.choose_file(crate::files::Want::One, "Open file", &[], |shell, path| {
                    if let Ok(url) = url::Url::from_file_path(&path) {
                        shell.open(url.as_str());
                    }
                });
            }
            Action::Back => {
                if let Some(page) = page {
                    page.back();
                }
            }
            Action::Forward => {
                if let Some(page) = page {
                    page.forward();
                }
            }
            Action::Space(i) => {
                let id = self.state.borrow().spaces.get(i).map(|s| s.id);
                if let Some(id) = id {
                    self.show_space(id);
                }
            }
            Action::PreviousSpace | Action::NextSpace => {
                let id = {
                    let state = self.state.borrow();
                    let count = state.spaces.len();
                    if count == 0 {
                        None
                    } else {
                        let now = state
                            .spaces
                            .iter()
                            .position(|space| space.id == state.active)
                            .unwrap_or(0) as i32;
                        let step = if matches!(action, Action::NextSpace) {
                            1
                        } else {
                            -1
                        };
                        Some(state.spaces[(now + step).rem_euclid(count as i32) as usize].id)
                    }
                };
                if let Some(id) = id {
                    self.show_space(id);
                }
            }
            Action::NewSpace => self.edit(None),
            Action::EditSpace => {
                let id = self.state.borrow().space().id;
                self.edit(Some(id));
            }
            Action::Passwords => {
                self.close_panels();
                self.passwords.open(page);
            }
            Action::Find => {
                if let (Some(window), Some(_)) = (self.window.upgrade(), page) {
                    self.close_panels();
                    window.set_find_open(true);
                    window.set_find_turn(window.get_find_turn().wrapping_add(1));
                    self.find(&window.get_find_text(), true, false);
                }
            }
            Action::FindNext(forward) => {
                if let Some(window) = self.window.upgrade() {
                    if window.get_find_open() {
                        self.find(&window.get_find_text(), forward, true);
                    } else {
                        self.act(Action::Find);
                    }
                }
            }
            Action::Zoom(by) => {
                if let Some(page) = page {
                    let origin = page
                        .address()
                        .and_then(|url| web::origin(&url))
                        .unwrap_or_default();
                    let current = page.zoom_level();
                    let next = if by == 0 {
                        1.0
                    } else if by > 0 {
                        (current * 1.1).min(5.0)
                    } else {
                        (current / 1.1).max(0.25)
                    };
                    let shown = self.shown.get();
                    if shown.is_some_and(|id| self.private(id)) {
                        self.private_zooms.borrow_mut().insert(origin, next);
                    } else if let Err(error) = self.settings.borrow_mut().set_zoom(&origin, next) {
                        self.say(&error);
                    }
                    page.set_zoom(next);
                    self.refresh();
                }
            }
            Action::Fullscreen => {
                if self.page_fullscreen.get() {
                    self.end_page_fullscreen();
                } else {
                    self.fullscreen(self.before_fullscreen.get().is_none());
                }
            }
            Action::Sidebar => self.sidebar_toggled(),
            Action::History => self.open_library("history"),
            Action::Bookmarks => self.open_library("bookmarks"),
            Action::BookmarkPage => self.toggle_bookmark(),
            Action::AdsHere => {
                let shown = self.state.borrow().space().active;
                if let Some(id) = shown {
                    self.toggle_ads(id);
                }
            }
            Action::PrivateSpace => {
                {
                    let mut state = self.state.borrow_mut();
                    let before = state.active;
                    let private = state.show_private();
                    let empty = state
                        .find_space(private)
                        .is_some_and(|space| space.tabs.is_empty());
                    if before != private && empty {
                        self.new_private_from.set(Some(before));
                    } else if !empty {
                        self.new_private_from.set(None);
                    }
                }
                self.show();
                self.ask(true);
            }
            Action::Downloads => self.open_library("downloads"),
            Action::Settings => self.open_library("settings"),
            Action::Print => {
                if let Some(page) = page {
                    page.print();
                }
            }
            Action::Reader => {
                if let Some(page) = page {
                    page.reader();
                }
            }
            Action::SavePage => {
                if let Some(page) = page {
                    page.save_page();
                }
            }
            Action::Note => {
                if self.state.borrow().space().private {
                    self.say("Notes are not saved from Private spaces");
                    return;
                }
                let shown = self.state.borrow().space().active;
                let tab = shown.and_then(|id| self.state.borrow().tab(id).cloned());
                let tab = tab.filter(|t| web::origin(&t.url).is_some());
                if let (Some(page), Some(tab)) = (page, tab) {
                    let shell = Rc::downgrade(self);
                    page.selected(move |text| {
                        if let Some(shell) = shell.upgrade() {
                            shell.keep_note(&text, &tab.title, &tab.url);
                        }
                    });
                }
            }
        }
    }

    fn advance_icons(self: &Rc<Self>, id: Id) -> bool {
        if self.favicons.borrow().contains_key(&id) {
            return false;
        }
        let Some(candidates) = self.icon_candidates.borrow().get(&id).cloned() else {
            return false;
        };
        for url in candidates {
            if self.icon_failed.borrow().contains(&url) {
                continue;
            }
            let cached = self.icon_cache.borrow().get(&url).cloned();
            if let Some(image) = cached {
                self.favicons.borrow_mut().insert(id, image);
                return true;
            }
            if self.icon_waiting.borrow().contains(&url) {
                return false;
            }
            self.icon_waiting.borrow_mut().insert(url.clone());
            crate::icons::start(url);
            let shell = Rc::downgrade(self);
            self.icon_timer
                .start(TimerMode::Repeated, Duration::from_millis(80), move || {
                    if let Some(shell) = shell.upgrade() {
                        shell.pump_icons();
                    }
                });
            return false;
        }
        false
    }

    fn pump_icons(self: &Rc<Self>) {
        for (url, result) in crate::icons::take() {
            self.icon_waiting.borrow_mut().remove(&url);
            match result {
                Some(icon) => {
                    let image = crate::icons::to_slint(&icon);
                    self.icon_cache.borrow_mut().insert(url, image);
                }
                None => {
                    self.icon_failed.borrow_mut().insert(url);
                }
            }
        }
        let ids: Vec<Id> = self
            .state
            .borrow()
            .spaces
            .iter()
            .flat_map(|s| s.tabs.iter().map(|t| t.id))
            .collect();
        let mut changed = false;
        for id in ids {
            changed |= self.advance_icons(id);
        }
        if changed {
            self.refresh();
        }
        if self.icon_waiting.borrow().is_empty() {
            self.icon_timer.stop();
        }
    }

    pub fn sidebar_resized(self: &Rc<Self>, width: f32, done: bool) {
        let width = width.clamp(180.0, 480.0);
        self.state.borrow_mut().sidebar_width = width;
        if let Some(window) = self.window.upgrade() {
            if (window.get_sidebar_width() - width).abs() > 0.01 {
                window.set_sidebar_width(width);
            }
            window.set_essential_cols(essential_columns(width));
        }
        if done {
            self.save_spaces();
        } else {
            self.save_soon();
        }
    }

    pub fn sidebar_toggled(self: &Rc<Self>) {
        if let Some(window) = self.window.upgrade() {
            let open = !window.get_sidebar();
            window.set_sidebar(open);
            window.set_peek(false);
            self.state.borrow_mut().sidebar_open = open;
            self.save_spaces();
        }
    }

    fn save_soon(self: &Rc<Self>) {
        let shell = Rc::downgrade(self);
        self.saving.start(
            TimerMode::SingleShot,
            Duration::from_millis(200),
            move || {
                let Some(shell) = shell.upgrade() else { return };
                shell.save_spaces();
            },
        );
    }

    /// Save the spaces now when their contents changed, so a crash loses as
    /// little as possible.
    fn save_spaces(&self) {
        let mut state = self.state.borrow().clone();
        if !state.space().private {
            self.last_public.set(Some(state.active));
        } else {
            let last = self
                .last_public
                .get()
                .filter(|id| state.spaces.iter().any(|s| s.id == *id && !s.private));
            state.active = last
                .or_else(|| state.spaces.iter().find(|s| !s.private).map(|s| s.id))
                .unwrap_or(state.active);
        }
        state.spaces.retain(|s| !s.private);
        let public: HashSet<Id> = state.spaces.iter().map(|s| s.id).collect();
        state.closed.retain(|tab| public.contains(&tab.space));
        {
            let saved = self.saved.borrow();
            if saved.as_ref() == Some(&state) {
                return;
            }
        }
        let file = self.profile.join("spaces.json");
        match state.save(&file) {
            Ok(()) => *self.saved.borrow_mut() = Some(state),
            Err(error) => eprintln!("breadweb: could not save the spaces: {error}"),
        }
    }

    pub fn move_space(self: &Rc<Self>, from: usize, to: usize) {
        let mut state = self.state.borrow_mut();
        let count = state.spaces.len();
        if from >= count || to >= count || from == to {
            return;
        }
        let space = state.spaces.remove(from);
        state.spaces.insert(to, space);
        drop(state);
        self.refresh();
    }

    fn close_panels(&self) {
        self.suggest_turn.set(self.suggest_turn.get() + 1);
        self.suggest_timer.stop();
        self.suggestions.borrow_mut().clear();
        self.suggest_text.borrow_mut().clear();
        self.passkeys.cancel_active();
        if let Some(window) = self.window.upgrade() {
            self.passwords.close();
            let library = window.global::<Library>();
            library.set_open(false);
            library.set_armed("".into());
            window.global::<Keyboard>().set_on_button(false);
            window.set_ask_open(false);
            window.set_editor_open(false);
            window.invoke_focus_page();
        }
    }

    fn ask(self: &Rc<Self>, new_tab: bool) {
        self.close_panels();
        self.for_new_tab.set(new_tab);
        let text = if new_tab {
            String::new()
        } else {
            let state = self.state.borrow();
            let shown = state.space().active.and_then(|id| state.tab(id));
            shown.map(|t| t.url.clone()).unwrap_or_default()
        };
        if let Some(window) = self.window.upgrade() {
            window.set_ask_text(text.as_str().into());
            self.suggest(&text);
            window.set_panel_turn(window.get_panel_turn().wrapping_add(1));
            window.set_ask_open(true);
        }
    }

    fn suggest(self: &Rc<Self>, text: &str) {
        let turn = self.suggest_turn.get() + 1;
        self.suggest_turn.set(turn);
        *self.suggest_text.borrow_mut() = text.to_owned();
        self.suggestions.borrow_mut().clear();
        self.render_hits(text);
        let query = text.trim().to_owned();
        if query.is_empty()
            || self.state.borrow().space().private
            || !self.settings.borrow().suggestions
            || !words::target(text).is_some_and(|(_, search)| search)
        {
            self.suggest_timer.stop();
            return;
        }
        let shell = Rc::downgrade(self);
        self.suggest_timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(150),
            move || {
                let Some(shell) = shell.upgrade() else { return };
                if shell.suggest_turn.get() != turn || shell.suggest_text.borrow().trim() != query {
                    return;
                }
                crate::suggest::start(turn, query.clone());
                shell.suggest_pending.set(shell.suggest_pending.get() + 1);
                let weak = Rc::downgrade(&shell);
                shell.suggest_poll.start(
                    TimerMode::Repeated,
                    Duration::from_millis(60),
                    move || {
                        if let Some(shell) = weak.upgrade() {
                            shell.pump_suggestions();
                        }
                    },
                );
            },
        );
    }

    fn pump_suggestions(self: &Rc<Self>) {
        let done = crate::suggest::take();
        if !done.is_empty() {
            self.suggest_pending
                .set(self.suggest_pending.get().saturating_sub(done.len() as u32));
        }
        let current = self.suggest_turn.get();
        for (turn, list) in done {
            if turn == current {
                let selected = self.choices.borrow().get(self.choice.get()).cloned();
                *self.suggestions.borrow_mut() = list;
                let text = self.suggest_text.borrow().clone();
                self.render_hits(&text);
                let at = kept_hit(&self.choices.borrow(), selected.as_ref());
                self.choice.set(at);
                if let Some(window) = self.window.upgrade() {
                    window.set_hit(at as i32);
                }
            }
        }
        if self.suggest_pending.get() == 0 {
            self.suggest_poll.stop();
        }
    }

    fn render_hits(&self, text: &str) {
        const MOST: usize = 8;
        let mut choices = Vec::new();
        let mut hits: Vec<Hit> = Vec::new();
        let private = self.state.borrow().space().private;
        let trimmed = text.trim();
        let target = words::target(text);
        if let Some((url, search)) = &target {
            hits.push(Hit {
                icon: if *search { "search" } else { "globe" }.into(),
                title: if *search { trimmed } else { words::short(url) }.into(),
                note: if *search { words::engine().name } else { "" }.into(),
            });
            choices.push(Choice::Go(url.clone()));
        }
        if trimmed.is_empty() {
            for prior in self.searches.borrow().terms().iter().filter(|_| !private) {
                if hits.len() >= MOST {
                    break;
                }
                hits.push(Hit {
                    icon: "history".into(),
                    title: prior.as_str().into(),
                    note: "Search history".into(),
                });
                choices.push(Choice::Go(words::search_url(prior)));
            }
        } else {
            let wanted = trimmed.to_lowercase();
            let tokens: Vec<String> = wanted.split_whitespace().map(str::to_owned).collect();
            {
                let state = self.state.borrow();
                let tabs = state
                    .spaces
                    .iter()
                    .filter(|space| space.private == private)
                    .flat_map(|s| s.tabs.iter().map(move |t| (s, t)));
                let found = tabs.filter(|(_, t)| {
                    Some(t.id) != self.shown.get()
                        && (t.title.to_lowercase().contains(&wanted)
                            || t.url.to_lowercase().contains(&wanted))
                });
                for (space, tab) in found.take(6) {
                    if hits.len() >= MOST {
                        break;
                    }
                    hits.push(Hit {
                        icon: space.icon.as_str().into(),
                        title: name(&tab.title, &tab.url).into(),
                        note: format!("Open in {}", space.name).into(),
                    });
                    choices.push(Choice::Show(tab.id));
                }
            }
            let mut seen_urls = Vec::new();
            for bookmark in self.bookmarks.borrow().search(trimmed, 3) {
                if hits.len() >= MOST {
                    break;
                }
                seen_urls.push(bookmark.url.clone());
                hits.push(Hit {
                    icon: "star".into(),
                    title: name(&bookmark.title, &bookmark.url).into(),
                    note: "Bookmark".into(),
                });
                choices.push(Choice::Go(bookmark.url));
            }
            let visits = if private {
                Vec::new()
            } else {
                self.history.borrow().search(trimmed, 4)
            };
            for visit in visits {
                if hits.len() >= MOST {
                    break;
                }
                if seen_urls.contains(&visit.url) {
                    continue;
                }
                seen_urls.push(visit.url.clone());
                hits.push(Hit {
                    icon: "history".into(),
                    title: name(&visit.title, &visit.url).into(),
                    note: "History".into(),
                });
                choices.push(Choice::Go(visit.url));
            }
            for prior in self.searches.borrow().terms().iter().filter(|_| !private) {
                if hits.len() >= MOST {
                    break;
                }
                let lower = prior.to_lowercase();
                if lower == wanted || !tokens.iter().all(|t| lower.contains(t)) {
                    continue;
                }
                hits.push(Hit {
                    icon: "history".into(),
                    title: prior.as_str().into(),
                    note: "Search history".into(),
                });
                choices.push(Choice::Go(words::search_url(prior)));
            }
            if target.as_ref().is_some_and(|(_, search)| *search) {
                let seen: Vec<String> = hits.iter().map(|h| h.title.to_lowercase()).collect();
                for suggestion in self.suggestions.borrow().iter() {
                    if hits.len() >= MOST {
                        break;
                    }
                    let lower = suggestion.to_lowercase();
                    if seen.contains(&lower) {
                        continue;
                    }
                    hits.push(Hit {
                        icon: "search".into(),
                        title: suggestion.as_str().into(),
                        note: format!("{} suggestion", words::engine().name).into(),
                    });
                    choices.push(Choice::Go(words::search_url(suggestion)));
                }
            }
        }
        *self.choices.borrow_mut() = choices;
        self.choice.set(0);
        if let Some(window) = self.window.upgrade() {
            while self.hits.row_count() > hits.len() {
                self.hits.remove(self.hits.row_count() - 1);
            }
            for (i, hit) in hits.into_iter().enumerate() {
                if i < self.hits.row_count() {
                    self.hits.set_row_data(i, hit);
                } else {
                    self.hits.push(hit);
                }
            }
            window.set_hit(0);
        }
    }

    fn abandon_empty_private(self: &Rc<Self>) {
        let Some(back) = self.new_private_from.take() else {
            return;
        };
        {
            let mut state = self.state.borrow_mut();
            let active = state.active;
            if let Some(space) = state.find_space(active)
                && space.private
                && space.tabs.is_empty()
                && state.find_space(back).is_some()
            {
                state.active = back;
            }
        }
        self.show();
    }

    fn choose(self: &Rc<Self>, i: usize) {
        self.new_private_from.take();
        let choice = self.choices.borrow().get(i).cloned();
        match choice {
            None => {}
            Some(Choice::Show(id)) => self.show_tab(id),
            Some(Choice::Go(url)) => {
                if let Some(query) = words::searched(&url)
                    && !self.state.borrow().space().private
                {
                    self.searches.borrow_mut().remember(&query);
                }
                self.close_panels();
                match self.page().filter(|_| !self.for_new_tab.get()) {
                    Some(page) => page.go(&url),
                    None => self.open(&url),
                }
            }
        }
    }

    fn library_key(self: &Rc<Self>, text: &str, shift: bool, control: bool) -> bool {
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let ui = window.global::<Library>();
        if !ui.get_open() {
            return false;
        }
        let is = |key: Key| text.starts_with(char::from(key));
        if is(Key::Escape) {
            self.close_library();
            return true;
        }
        if ui.get_mode() == "settings" {
            let count = self.setting_rows.row_count() as i32;
            let hit = ui.get_hit();
            if is(Key::DownArrow) || is(Key::UpArrow) {
                let step = if is(Key::UpArrow) { -1 } else { 1 };
                ui.set_armed("".into());
                ui.set_hit((hit + step).rem_euclid(count.max(1)));
            } else if is(Key::RightArrow) {
                self.show_section(ui.get_section() + 1);
            } else if is(Key::LeftArrow) {
                self.show_section(ui.get_section() - 1);
            } else if is(Key::Return) || text == " " {
                self.setting_chosen(hit.max(0) as usize);
            } else {
                return control;
            }
            return true;
        }
        let count = self.library_choices.borrow().len();
        if is(Key::Return) && control {
            let hit = ui.get_hit().max(0) as usize;
            self.library_chosen_new(hit, shift);
            return true;
        }
        if is(Key::Return) {
            let hit = ui.get_hit().max(0) as usize;
            self.library_chosen(hit);
            return true;
        }
        if count > 0 && (is(Key::UpArrow) || is(Key::DownArrow)) {
            let hit = ui.get_hit().max(0) as usize;
            let step = if is(Key::UpArrow) { count - 1 } else { 1 };
            ui.set_hit(((hit + step) % count) as i32);
            return true;
        }
        if is(Key::Delete) && shift && !control {
            let hit = ui.get_hit().max(0) as usize;
            self.library_removed(hit);
            return true;
        }
        false
    }

    fn open_library(self: &Rc<Self>, mode: &str) {
        self.close_panels();
        if let Some(window) = self.window.upgrade() {
            let ui = window.global::<Library>();
            ui.set_mode(mode.into());
            ui.set_search("".into());
            ui.set_status("".into());
            ui.set_hit(0);
            ui.set_open(true);
        }
        self.refresh_library();
    }

    fn close_library(&self) {
        if let Some(window) = self.window.upgrade() {
            let ui = window.global::<Library>();
            ui.set_open(false);
            ui.set_armed("".into());
            window.invoke_focus_page();
        }
    }

    fn library_mode(self: &Rc<Self>, mode: &str) {
        if let Some(window) = self.window.upgrade() {
            let ui = window.global::<Library>();
            ui.set_mode(mode.into());
            ui.set_armed("".into());
            ui.set_search("".into());
            ui.set_status("".into());
            ui.set_hit(0);
        }
        self.refresh_library();
    }

    fn refresh_library(&self) {
        self.draw_settings();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<Library>();
        let mode = ui.get_mode().to_string();
        if mode == "settings" {
            return;
        }
        let search = ui.get_search().to_string();
        let mut rows = Vec::new();
        let mut choices = Vec::new();
        if mode == "history" {
            let limit = self.history.borrow().len().max(1);
            for visit in self.history.borrow().search(&search, limit) {
                rows.push(BrowserItem {
                    title: name(&visit.title, &visit.url).into(),
                    url: words::short(&visit.url).into(),
                    note: when(visit.time).into(),
                    icon: "history".into(),
                    marked: false,
                });
                choices.push(LibraryChoice::Open(visit.url));
            }
        } else if mode == "bookmarks" {
            let limit = self.bookmarks.borrow().items().len().max(1);
            for bookmark in self.bookmarks.borrow().search(&search, limit) {
                rows.push(BrowserItem {
                    title: name(&bookmark.title, &bookmark.url).into(),
                    url: words::short(&bookmark.url).into(),
                    note: "Bookmark".into(),
                    icon: "bookmark".into(),
                    marked: true,
                });
                choices.push(LibraryChoice::Open(bookmark.url));
            }
        } else if mode == "downloads" {
            let wanted = search.to_lowercase();
            for item in self.downloads.borrow().items() {
                if !wanted.is_empty()
                    && !item.name.to_lowercase().contains(&wanted)
                    && !item.url.to_lowercase().contains(&wanted)
                {
                    continue;
                }
                rows.push(BrowserItem {
                    title: item.name.clone().into(),
                    url: item.path.clone().into(),
                    note: item.note().into(),
                    icon: "download".into(),
                    marked: false,
                });
                choices.push(LibraryChoice::Path(PathBuf::from(&item.path)));
            }
        }
        let count = choices.len();
        let total = match mode.as_str() {
            "bookmarks" => self.bookmarks.borrow().items().len(),
            "history" => self.history.borrow().len(),
            _ => 0,
        };
        if ui.get_total() != total as i32 {
            ui.set_armed("".into());
        }
        ui.set_total(total as i32);
        ui.set_list_note(
            match mode.as_str() {
                "history" | "bookmarks" if search.trim().is_empty() => format!("{total} saved"),
                "history" | "bookmarks" => format!("{total} saved, {count} match"),
                "downloads" => format!("{count} downloads"),
                _ => String::new(),
            }
            .into(),
        );
        *self.library_choices.borrow_mut() = choices;
        self.library_rows.set_vec(rows);
        let hit = if count == 0 {
            -1
        } else {
            ui.get_hit().clamp(0, count as i32 - 1)
        };
        ui.set_hit(hit);
    }

    fn library_chosen(self: &Rc<Self>, i: usize) {
        let choice = self.library_choices.borrow().get(i).cloned();
        match choice {
            Some(LibraryChoice::Open(url)) => {
                self.close_library();
                match self.page() {
                    Some(page) => page.go(&url),
                    None => self.open(&url),
                }
            }
            Some(LibraryChoice::Path(path)) => {
                if path.exists() {
                    saves::show(&path);
                } else {
                    saves::show(&saves::folder());
                }
            }
            None => {}
        }
    }

    fn library_chosen_new(self: &Rc<Self>, i: usize, background: bool) {
        let choice = self.library_choices.borrow().get(i).cloned();
        if let Some(LibraryChoice::Open(url)) = choice {
            self.close_library();
            let from = {
                let state = self.state.borrow();
                state.space().active.filter(|_| !background)
            };
            self.state.borrow_mut().add_tab(&url, from, !background);
            self.show();
        }
    }

    fn library_removed(self: &Rc<Self>, i: usize) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<Library>();
        ui.set_armed("".into());
        let mode = ui.get_mode();
        let choice = self.library_choices.borrow().get(i).cloned();
        let removed = match choice {
            Some(LibraryChoice::Open(url)) if mode == "bookmarks" => self
                .bookmarks
                .borrow_mut()
                .remove(&url)
                .map(|(at, bookmark)| RemovedEntry::Bookmark(at, bookmark)),
            Some(LibraryChoice::Open(url)) if mode == "history" => self
                .history
                .borrow_mut()
                .remove(&url)
                .map(|(at, visit)| RemovedEntry::Visit(at, visit)),
            Some(LibraryChoice::Path(path)) if mode == "downloads" => {
                let removed = self
                    .downloads
                    .borrow_mut()
                    .remove(&path.to_string_lossy())
                    .map(|(at, download)| RemovedEntry::Download(at, download));
                self.clear_download_records(Some(&path));
                removed
            }
            _ => None,
        };
        if let Some(removed) = removed {
            self.library_undo.replace(Some(removed));
            ui.set_can_undo(true);
            ui.set_status("Item removed".into());
        }
        if let Some(error) = self.bookmarks.borrow_mut().take_error() {
            self.say(&error);
        }
        self.update_bookmarked();
        self.refresh_library();
    }

    fn undo_library_removal(&self) {
        match self.library_undo.take() {
            Some(RemovedEntry::Bookmark(at, item)) => self.bookmarks.borrow_mut().restore(at, item),
            Some(RemovedEntry::Visit(at, item)) => self.history.borrow_mut().restore(at, item),
            Some(RemovedEntry::Download(at, item)) => self.downloads.borrow_mut().restore(at, item),
            None => return,
        }
        if let Some(error) = self.bookmarks.borrow_mut().take_error() {
            self.say(&error);
        }
        if let Some(window) = self.window.upgrade() {
            let library = window.global::<Library>();
            library.set_can_undo(false);
            library.set_status("Removal undone".into());
        }
        self.update_bookmarked();
        self.refresh_library();
    }

    fn library_cleared(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<Library>();
        self.library_undo.take();
        ui.set_can_undo(false);
        ui.set_status("".into());
        let mode = ui.get_mode();
        if matches!(mode.as_str(), "history" | "bookmarks") {
            if !ui.get_search().is_empty() || ui.get_total() == 0 {
                return;
            }
            if ui.get_armed() != "clear-library" {
                ui.set_armed("clear-library".into());
                return;
            }
            ui.set_armed("".into());
        }
        if mode == "history" {
            self.history.borrow_mut().clear();
        } else if mode == "bookmarks" {
            self.bookmarks.borrow_mut().clear();
        } else if mode == "downloads" {
            self.downloads.borrow_mut().clear();
            self.clear_download_records(None);
        }
        if let Some(error) = self.bookmarks.borrow_mut().take_error() {
            self.say(&error);
        }
        self.refresh_library();
        self.update_bookmarked();
    }

    fn show_section(&self, section: i32) {
        if let Some(window) = self.window.upgrade() {
            let ui = window.global::<Library>();
            ui.set_section(section.rem_euclid(ui.get_sections().row_count() as i32));
            ui.set_hit(0);
            ui.set_status("".into());
            ui.set_armed("".into());
        }
        self.draw_settings();
    }

    fn draw_settings(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let settings = self.settings.borrow();
        let row = |id: &str, title: &str, note: &str| SettingItem {
            id: id.into(),
            title: title.into(),
            note: note.into(),
            ..Default::default()
        };
        let switch = |id, title, note, on| SettingItem {
            kind: "switch".into(),
            on,
            ..row(id, title, note)
        };
        let button = |id, title, note, value: &str| SettingItem {
            kind: "button".into(),
            value: value.into(),
            ..row(id, title, note)
        };
        let folder = saves::folder().display().to_string();
        let rows = match window.global::<Library>().get_section() {
            0 => vec![
                switch(
                    "reopen",
                    "Reopen tabs at start",
                    "Otherwise only Essentials come back",
                    settings.reopen_tabs,
                ),
                switch(
                    "dark",
                    "Dark sites",
                    "Sites that have a dark theme use it",
                    settings.dark_sites,
                ),
                button("folder", "Downloads folder", &folder, "Change"),
                button(
                    "default",
                    "Default browser",
                    "Open links from other apps in breadweb",
                    "Set",
                ),
            ],
            1 => vec![
                button(
                    "engine",
                    "Search engine",
                    "Used for what you type in the address field",
                    words::engine().name,
                ),
                switch(
                    "suggestions",
                    "Search suggestions",
                    "Sends what you type to the search engine",
                    settings.suggestions,
                ),
            ],
            2 => vec![
                switch(
                    "ads",
                    "Block ads and trackers",
                    "Ctrl+Shift+B allows them on one site",
                    settings.block_ads,
                ),
                switch(
                    "sponsor",
                    "SponsorBlock",
                    "Skip sponsors, intros and outros on YouTube",
                    settings.sponsorblock,
                ),
                switch(
                    "seqta-dark",
                    "SEQTA dark mode",
                    "Midnight styling for SEQTA Learn",
                    settings.seqta_dark,
                ),
                switch(
                    "https",
                    "HTTPS only",
                    "Open every page over a secure connection",
                    settings.https_only,
                ),
                switch(
                    "dnt",
                    "Do Not Track",
                    "Ask sites not to follow you",
                    settings.do_not_track,
                ),
                switch(
                    "logins",
                    "Offer to save logins",
                    "After you log in somewhere new",
                    settings.offer_logins,
                ),
                switch(
                    "codes",
                    "Copy one-time codes",
                    "After a login that has one is filled",
                    settings.copy_codes,
                ),
            ],
            3 => vec![
                button(
                    "import",
                    "Import bookmarks",
                    "From another browser's HTML file",
                    "Choose",
                ),
                button("export", "Export bookmarks", &folder, "Export"),
                button(
                    "clear:history",
                    "Browsing history",
                    "Every page you visited",
                    "Clear",
                ),
                button(
                    "clear:search",
                    "Search history",
                    "What you searched for",
                    "Clear",
                ),
                button(
                    "clear:cookies",
                    "Cookies and cache",
                    "Logs you out of sites, in every space",
                    "Clear",
                ),
                button(
                    "clear:permissions",
                    "Site permissions",
                    "Sites ask again for the camera, location and so on",
                    "Clear",
                ),
                button(
                    "clear:all",
                    "All of it",
                    "Everything above and the list of downloads. Bookmarks stay",
                    "Clear all",
                ),
            ],
            _ => Vec::new(),
        };
        for (i, item) in rows.iter().enumerate() {
            match self.setting_rows.row_data(i) {
                None => self.setting_rows.push(item.clone()),
                Some(old) if old != *item => self.setting_rows.set_row_data(i, item.clone()),
                Some(_) => {}
            }
        }
        while self.setting_rows.row_count() > rows.len() {
            self.setting_rows.remove(rows.len());
        }
    }

    fn setting_chosen(self: &Rc<Self>, i: usize) {
        let Some(item) = self.setting_rows.row_data(i) else {
            return;
        };
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<Library>();
        ui.set_hit(i as i32);
        let armed = ui.get_armed();
        ui.set_armed("".into());
        ui.set_status("".into());
        match item.id.as_str() {
            "folder" => return self.choose_downloads(),
            "default" => return self.set_default_browser(),
            "import" => return self.import_bookmarks(),
            "export" => return self.export_bookmarks(),
            // It cannot be undone, so it takes a second press.
            id if id.starts_with("clear:") => {
                if armed == item.id {
                    self.clear_data(&id["clear:".len()..]);
                } else {
                    ui.set_armed(item.id);
                }
                return;
            }
            _ => {}
        }
        {
            let mut settings = self.settings.borrow_mut();
            let all = &mut *settings;
            let flag = match item.id.as_str() {
                "reopen" => &mut all.reopen_tabs,
                "dark" => &mut all.dark_sites,
                "suggestions" => &mut all.suggestions,
                "ads" => &mut all.block_ads,
                "sponsor" => &mut all.sponsorblock,
                "seqta-dark" => &mut all.seqta_dark,
                "https" => &mut all.https_only,
                "dnt" => &mut all.do_not_track,
                "logins" => &mut all.offer_logins,
                "codes" => &mut all.copy_codes,
                _ => {
                    let names: Vec<_> = words::ENGINES.iter().map(|e| e.name).collect();
                    let now = names.iter().position(|n| *n == all.engine).unwrap_or(0);
                    all.engine = names[(now + 1) % names.len()].into();
                    &mut false
                }
            };
            *flag = !*flag;
            let saved = settings.save();
            drop(settings);
            if let Err(error) = saved {
                self.say(&error);
            }
        }
        self.apply_settings();
        self.draw_settings();
    }

    /// Allow or block ads on the site of this tab.
    fn toggle_ads(self: &Rc<Self>, id: Id) {
        if self.private(id) {
            return;
        }
        let url = self.state.borrow().tab(id).map(|t| t.url.clone());
        let site = crate::adblock::host(&url.unwrap_or_default()).to_owned();
        if site.is_empty() || !crate::adblock::enabled() {
            return;
        }
        let saved = {
            let mut settings = self.settings.borrow_mut();
            if settings.ads_allowed.contains(&site) {
                settings.ads_allowed.retain(|s| *s != site);
            } else {
                settings.ads_allowed.push(site.clone());
            }
            settings.save()
        };
        if let Err(error) = saved {
            self.say(&error);
        }
        self.apply_settings();
        // Reload matching pages so they use the new rule, while keeping any
        // page that has unsaved work open if the user chooses Stay.
        let pages: Vec<_> = self
            .pages
            .borrow()
            .iter()
            .filter_map(|(tab, page)| {
                let url = self.state.borrow().tab(*tab).map(|t| t.url.clone());
                url.filter(|url| crate::adblock::host(url) == site)
                    .map(|_| page.clone())
            })
            .collect();
        for page in pages {
            page.reload();
        }
        self.show();
    }

    fn choose_downloads(self: &Rc<Self>) {
        self.choose_file(
            crate::files::Want::Folder,
            "Downloads folder",
            &[],
            |shell, folder| {
                shell.settings.borrow_mut().downloads = Some(folder);
                if let Err(error) = shell.settings.borrow().save() {
                    shell.say(&error);
                }
                shell.apply_settings();
                shell.draw_settings();
            },
        );
    }

    /// Ask for a file or folder, and do something with it if one was chosen.
    fn choose_file(
        self: &Rc<Self>,
        want: crate::files::Want,
        title: &str,
        kinds: &[&str],
        done: fn(&Rc<Self>, PathBuf),
    ) {
        // The answer comes through another thread, which cannot hold the shell.
        thread_local! {
            static ASKED: RefCell<std::rc::Weak<Shell>> = RefCell::default();
        }
        ASKED.set(Rc::downgrade(self));
        let ask = crate::files::Ask {
            want,
            title: title.into(),
            name: String::new(),
            kinds: kinds.iter().map(|k| (*k).into()).collect(),
        };
        crate::files::ask(ask, move |paths| {
            let shell = ASKED.with_borrow(|s| s.upgrade());
            if let Some((shell, path)) = shell.zip(paths.into_iter().next()) {
                done(&shell, path);
            }
        });
    }

    fn apply_settings(&self) {
        self.passwords.copy_codes(self.settings.borrow().copy_codes);
        let settings = self.settings.borrow().clone();
        crate::settings::set_https_only(settings.https_only);
        words::set_engine(&settings.engine);
        crate::web::apply_settings(&settings);
        let pages: Vec<_> = self.pages.borrow().values().cloned().collect();
        for page in pages {
            page.follow_look();
            page.seqta_dark();
        }
    }

    fn clear_data(&self, what: &str) {
        self.library_undo.take();
        if let Some(window) = self.window.upgrade() {
            window.global::<Library>().set_can_undo(false);
        }
        let mut done = Vec::new();
        let mut cache_pending = false;
        if matches!(what, "history" | "all") {
            self.history.borrow_mut().clear();
            done.push("history");
        }
        if matches!(what, "search" | "all") {
            self.searches.borrow_mut().clear();
            done.push("search history");
        }
        if matches!(what, "cookies" | "all") {
            let own: Vec<Id> = {
                let state = self.state.borrow();
                let own = state.spaces.iter().filter(|s| s.own_logins);
                own.map(|s| s.id).collect()
            };
            let mut contexts: Vec<(CacheContext, RequestContext)> = Vec::new();
            if let Some(shared) = web::shared_context() {
                contexts.push((CacheContext::Shared, shared));
            }
            for id in own {
                if let Some(logins) = self.logins(id) {
                    contexts.push((CacheContext::Space(id), logins));
                }
            }
            let any_active = !self.active_transfers.borrow().is_empty();
            for (key, context) in contexts {
                web::delete_cookies(&context);
                if any_active {
                    self.pending_caches.borrow_mut().insert(key);
                } else {
                    web::clear_cache(&context);
                }
            }
            if any_active {
                cache_pending = true;
                done.push("cookies");
                self.save_pending_caches();
            } else {
                done.push("cookies and cache");
            }
        }
        if matches!(what, "permissions" | "all") {
            crate::permissions::clear();
            done.push("site permissions");
        }
        if what == "all" {
            done.push("downloads");
            self.downloads.borrow_mut().clear();
            self.clear_download_records(None);
        }
        if let Some(window) = self.window.upgrade() {
            let message = if done.is_empty() {
                "Nothing to clear".to_owned()
            } else if cache_pending {
                format!(
                    "Cleared {}; cache clears when transfers finish",
                    done.join(", ")
                )
            } else {
                format!("Cleared {}", done.join(", "))
            };
            window.global::<Library>().set_status(message.into());
        }
        self.refresh_library();
    }

    fn export_bookmarks(&self) {
        let message = match self.bookmarks.borrow().export_to(&saves::folder()) {
            Ok(path) => format!("Saved {}", path.display()),
            Err(error) => format!("Could not save bookmarks: {error}"),
        };
        if let Some(window) = self.window.upgrade() {
            window.global::<Library>().set_status(message.into());
        }
    }

    fn import_bookmarks(self: &Rc<Self>) {
        let want = crate::files::Want::One;
        self.choose_file(
            want,
            "Import bookmarks",
            &[".html", ".htm"],
            |shell, path| {
                let message = match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let done = shell.bookmarks.borrow_mut().import_html(&text);
                        let mut message = format!("Imported {} bookmarks", done.added);
                        if done.duplicates > 0 {
                            message.push_str(&format!(", {} duplicates", done.duplicates));
                        }
                        if done.skipped > 0 {
                            message.push_str(&format!(", {} skipped", done.skipped));
                        }
                        message
                    }
                    Err(error) => format!("It could not be read: {error}"),
                };
                if let Some(error) = shell.bookmarks.borrow_mut().take_error() {
                    shell.say(&error);
                }
                shell.update_bookmarked();
                if let Some(window) = shell.window.upgrade() {
                    window.global::<Library>().set_status(message.into());
                }
            },
        );
    }

    fn set_default_browser(&self) {
        let message = match install_desktop_entry() {
            Ok(()) => "breadweb is now the default browser".to_owned(),
            Err(error) => format!("Could not set the default: {error}"),
        };
        if let Some(window) = self.window.upgrade() {
            window.global::<Library>().set_status(message.into());
        }
    }

    fn toggle_bookmark(&self) {
        let tab = {
            let state = self.state.borrow();
            let tab = state.space().active.and_then(|id| state.tab(id));
            tab.map(|t| (t.url.clone(), t.title.clone()))
        };
        let Some((url, title)) = tab else { return };
        let added = self.bookmarks.borrow_mut().toggle(&url, &title);
        let error = self.bookmarks.borrow_mut().take_error();
        self.update_bookmarked();
        if let Some(error) = error {
            self.say(&error);
        } else if let Some(window) = self.window.upgrade() {
            window.global::<Library>().set_status(
                if added {
                    "Bookmark added"
                } else {
                    "Bookmark removed"
                }
                .into(),
            );
        }
        if window_open(&self.window) {
            self.refresh_library();
        }
    }

    fn update_bookmarked(&self) {
        if let Some(window) = self.window.upgrade() {
            let marked = {
                let state = self.state.borrow();
                state
                    .space()
                    .active
                    .and_then(|id| state.tab(id))
                    .is_some_and(|t| self.bookmarks.borrow().contains(&t.url))
            };
            window.global::<Library>().set_current_bookmarked(marked);
        }
    }

    fn edit(&self, id: Option<Id>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.close_panels();
        self.editing.set(id);
        let mut state = self.state.borrow_mut();
        window.set_editor_can_delete(id.is_some_and(|id| state.can_remove(id)));
        let icons = window.global::<Icons>().get_spaces();
        let unused = icons
            .iter()
            .find(|i| state.spaces.iter().all(|s| s.icon != i.as_str()))
            .unwrap_or_else(|| "globe".into());
        let space = id.and_then(|id| state.find_space(id));
        window.set_editor_new(space.is_none());
        window.set_editor_name(space.as_ref().map_or("", |s| s.name.as_str()).into());
        window.set_editor_icon(space.as_ref().map_or(unused, |s| s.icon.as_str().into()));
        window.set_editor_own_logins(space.as_ref().is_some_and(|s| s.own_logins));
        window.set_editor_private(space.as_ref().is_some_and(|s| s.private));
        window.set_panel_turn(window.get_panel_turn().wrapping_add(1));
        window.set_editor_open(true);
    }

    fn next_icon(&self, by: i32) {
        if let Some(window) = self.window.upgrade() {
            let icons: Vec<_> = window.global::<Icons>().get_spaces().iter().collect();
            let now = window.get_editor_icon();
            let at = icons.iter().position(|i| *i == now).unwrap_or(0) as i32;
            let to = (at + by).rem_euclid(icons.len() as i32);
            window.set_editor_icon(icons[to as usize].clone());
        }
    }

    fn save_space(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let typed = window.get_editor_name();
        let name = match typed.trim() {
            "" => "Space",
            name => name,
        };
        let icon = window.get_editor_icon();
        let own = window.get_editor_own_logins();
        let loaded: Vec<Id> = if let Some(id) = self.editing.get() {
            let state = self.state.borrow();
            let pages = self.pages.borrow();
            match state.spaces.iter().find(|space| space.id == id) {
                Some(space) if !space.private && space.own_logins != own => space
                    .tabs
                    .iter()
                    .filter(|tab| pages.contains_key(&tab.id))
                    .map(|tab| tab.id)
                    .collect(),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        if !loaded.is_empty() {
            self.pending_logins.replace(Some(PendingLogins {
                name: name.to_owned(),
                icon: icon.to_string(),
                own_logins: own,
            }));
            self.close_panels();
            self.ask_unload(loaded);
            return;
        }
        self.apply_space_edit(name, &icon, own);
        self.close_panels();
        self.show();
    }

    fn apply_space_edit(&self, name: &str, icon: &str, own: bool) {
        let mut state = self.state.borrow_mut();
        match self.editing.get().and_then(|id| state.find_space(id)) {
            Some(space) => {
                space.name = name.into();
                space.icon = icon.into();
                if !space.private {
                    space.own_logins = own;
                }
            }
            None => {
                state.add_space(name, icon, own);
            }
        }
    }

    fn delete_space(self: &Rc<Self>) {
        if let Some(id) = self.editing.take() {
            let tabs = {
                let mut state = self.state.borrow_mut();
                let tabs = state.remove_space(id);
                state.closed.retain(|tab| tab.space != id);
                tabs
            };
            for tab in tabs {
                self.close_page(tab);
            }
            // Its folder is still in use, so it goes at the next start.
            self.logins.borrow_mut().remove(&id);
            self.private_zooms.borrow_mut().clear();
            self.forget_private_saves(id);
        }
        self.close_panels();
        self.show();
    }

    /// Draw what is known now, and keep it soon. Returns the side that another
    /// space comes in from, or 0.
    fn refresh(self: &Rc<Self>) -> f32 {
        let Some(window) = self.window.upgrade() else {
            return 0.0;
        };
        let state = self.state.borrow();
        let pages = self.pages.borrow();
        let space = state.space();
        let place = state.spaces.iter().position(|s| s.id == space.id);
        let place = place.unwrap_or(0);
        let before = self.listed.replace(Some((space.id, place)));
        let same = before.is_some_and(|(id, _)| id == space.id);
        let from = match before {
            Some((_, old)) if !same => {
                if place > old {
                    1.0
                } else {
                    -1.0
                }
            }
            _ => 0.0,
        };
        let mut leaving = false;
        for (pinned, rows) in [(true, &self.pinned), (false, &self.tabs)] {
            let tabs = space.tabs.iter().filter(|t| t.pinned == pinned);
            let items = tabs.map(|t| TabItem {
                id: t.id,
                title: name(&t.title, &t.url).into(),
                letter: letter(name(&t.title, &t.url)).into(),
                favicon: self
                    .favicons
                    .borrow()
                    .get(&t.id)
                    .cloned()
                    .unwrap_or_default(),
                has_favicon: self.favicons.borrow().contains_key(&t.id),
                active: space.active == Some(t.id),
                loading: pages.get(&t.id).is_some_and(|p| p.loading()),
                asleep: !pages.contains_key(&t.id),
                fresh: false,
                leaving: false,
                playing: self.playing.borrow().contains(&t.id),
                muted: t.muted,
            });
            if same {
                leaving |= update_rows(rows, items.collect());
            } else {
                rows.set_vec(items.collect::<Vec<_>>());
            }
        }
        if leaving {
            let time = window.global::<Theme>().get_motion().max(0) as u64;
            let rows = [self.pinned.clone(), self.tabs.clone()];
            // Starts again for each one, so that none is cut short.
            let time = Duration::from_millis(time + 20);
            self.sweeping.start(TimerMode::SingleShot, time, move || {
                for rows in &rows {
                    for i in (0..rows.row_count()).rev() {
                        if rows.row_data(i).is_some_and(|r| r.leaving) {
                            rows.remove(i);
                        }
                    }
                }
            });
        }
        let order = space.order();
        // Only the listed tabs are unpinned; the pinned ones are the grid.
        let listed: Vec<_> = order.iter().filter(|t| !t.pinned).collect();
        let row = listed.iter().position(|t| Some(t.id) == space.active);
        window.set_active_row(row.map_or(-1, |r| r as i32));
        window.set_pinned_count(order.iter().filter(|t| t.pinned).count() as i32);

        let known: Vec<Id> = self.spaces.iter().map(|s| s.id).collect();
        let items = state.spaces.iter().map(|s| SpaceItem {
            id: s.id,
            name: s.name.as_str().into(),
            icon: s.icon.as_str().into(),
            active: s.id == space.id,
            fresh: !known.is_empty() && !known.contains(&s.id),
        });
        let items: Vec<_> = items.collect();
        // Spaces are only ever added at the end.
        for i in (0..known.len()).rev() {
            if !items.iter().any(|s| s.id == known[i]) {
                self.spaces.remove(i);
            }
        }
        for (i, item) in items.into_iter().enumerate() {
            match self.spaces.row_data(i) {
                None => self.spaces.push(item),
                Some(old) if old != item => self.spaces.set_row_data(i, item),
                Some(_) => {}
            }
        }
        window.set_active_space(place as i32);
        if from != 0.0 {
            window.invoke_turn_list(from);
        }
        window.set_space_name(space.name.as_str().into());
        window.set_space_own_logins(space.own_logins);
        window.set_space_private(space.private);
        let marked = space
            .active
            .and_then(|id| state.tab(id))
            .is_some_and(|t| self.bookmarks.borrow().contains(&t.url));
        window.global::<Library>().set_current_bookmarked(marked);
        let tab = space.active.and_then(|id| state.tab(id));
        window.set_page_title(tab.map_or("", |t| name(&t.title, &t.url)).into());
        window.set_page_address(tab.map_or("", |t| words::short(&t.url)).into());
        window.set_has_page(tab.is_some());
        let page = tab.and_then(|t| pages.get(&t.id));
        let (back, forward) = page.map_or((false, false), |p| p.ways());
        window.set_page_loading(page.is_some_and(|p| p.loading()));
        let zoom = page.map_or(1.0, |p| p.zoom_level());
        window.set_zoom_label(
            if (zoom - 1.0).abs() < 0.005 {
                String::new()
            } else {
                format!("{}%", (zoom * 100.0).round() as i32)
            }
            .into(),
        );
        window.set_page_progress(page.map_or(0.0, |p| p.progress()));
        window.set_can_go_back(back);
        window.set_can_go_forward(forward);

        drop(pages);
        drop(state);
        self.show_question(&window);

        self.save_spaces();
        from
    }
}

/// Where the page starts in the window, in the same units as the menus.
fn page_origin(window: &MainWindow) -> (f32, f32) {
    if window.get_sidebar() {
        (window.get_sidebar_width() + 8.0, 8.0)
    } else {
        (0.0, 0.0)
    }
}

fn window_open(window: &slint::Weak<MainWindow>) -> bool {
    window
        .upgrade()
        .is_some_and(|w| w.global::<Library>().get_open())
}

fn when(time: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let age = now.saturating_sub(time);
    if age < 60 {
        "Just now".into()
    } else if age < 3600 {
        format!("{}m ago", age / 60)
    } else if age < 86_400 {
        format!("{}h ago", age / 3600)
    } else {
        format!("{}d ago", age / 86_400)
    }
}

const DESKTOP_FILE: &str = "breadweb.desktop";
const DESKTOP_TEMPLATE: &str = include_str!("../data/breadweb.desktop");
const DESKTOP_MIME_TYPES: [&str; 12] = [
    "text/html",
    "text/xml",
    "application/xhtml+xml",
    "x-scheme-handler/http",
    "x-scheme-handler/https",
    "application/x-extension-htm",
    "application/x-extension-html",
    "application/x-extension-shtml",
    "application/x-extension-xhtml",
    "application/x-extension-xht",
    "x-scheme-handler/about",
    "x-scheme-handler/unknown",
];

fn install_desktop_entry() -> std::io::Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"));
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    std::fs::create_dir_all(&config)?;
    let apps = data.join("applications");
    let installed = installed_desktop_entry(&data);
    let exe = std::env::current_exe()?;
    install_desktop_entry_files(&data, installed.as_deref(), &exe)?;
    if apps.is_dir() {
        let _ = std::process::Command::new("update-desktop-database")
            .arg(&apps)
            .status();
    }
    register_defaults(|program, args| {
        Ok(std::process::Command::new(program)
            .args(args)
            .status()?
            .success())
    })
}

fn install_desktop_entry_files(
    data: &Path,
    installed: Option<&Path>,
    exe: &Path,
) -> std::io::Result<()> {
    let apps = data.join("applications");
    let local = apps.join(DESKTOP_FILE);
    if installed.is_some() {
        match std::fs::remove_file(&local) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        std::fs::create_dir_all(&apps)?;
        let program = desktop_program(data, exe)?;
        std::fs::write(&local, desktop_entry(&program))
    }
}

fn register_defaults(
    mut run: impl FnMut(&str, &[&str]) -> std::io::Result<bool>,
) -> std::io::Result<()> {
    let _ = run(
        "xdg-settings",
        &["set", "default-web-browser", DESKTOP_FILE],
    );
    for mime in DESKTOP_MIME_TYPES {
        if !run("xdg-mime", &["default", DESKTOP_FILE, mime])? {
            return Err(std::io::Error::other(format!(
                "xdg-mime default {mime} failed"
            )));
        }
    }
    Ok(())
}

fn installed_desktop_entry(data: &Path) -> Option<PathBuf> {
    let dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    installed_desktop_entry_in(data, &dirs)
}

fn installed_desktop_entry_in(data: &Path, dirs: &std::ffi::OsStr) -> Option<PathBuf> {
    let local = data.join("applications").join(DESKTOP_FILE);
    std::env::split_paths(dirs)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("applications").join(DESKTOP_FILE))
        .filter(|file| !same_file(file, &local))
        .find(|file| file.is_file())
}

fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn desktop_program(data: &Path, exe: &Path) -> std::io::Result<String> {
    if let Some(program) = plain_exec_path(exe) {
        return Ok(program);
    }
    let launcher = launcher_for(data, exe)?;
    plain_exec_path(&launcher).ok_or_else(|| {
        std::io::Error::other(format!(
            "{} cannot be written in a desktop entry",
            launcher.display()
        ))
    })
}

fn desktop_entry(program: &str) -> String {
    DESKTOP_TEMPLATE.replace("Exec=breadweb %U", &format!("Exec={program} %U"))
}

fn plain_exec_path(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    if !path.is_absolute() || text.is_empty() {
        return None;
    }
    let reserved = text.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(
                ch,
                '\\' | '"'
                    | '\''
                    | '$'
                    | '`'
                    | '|'
                    | '&'
                    | ';'
                    | '<'
                    | '>'
                    | '('
                    | ')'
                    | '#'
                    | '~'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '%'
                    | '!'
                    | '='
            )
    });
    if reserved {
        None
    } else {
        Some(text.to_owned())
    }
}

fn launcher_for(data: &Path, exe: &Path) -> std::io::Result<PathBuf> {
    let dir = data.join("breadweb-launcher");
    std::fs::create_dir_all(&dir)?;
    let launcher = dir.join("breadweb");
    let temp = dir.join(format!("breadweb.{}", std::process::id()));
    match std::fs::remove_file(&temp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::os::unix::fs::symlink(exe, &temp)?;
    if let Err(error) = std::fs::rename(&temp, &launcher) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(launcher)
}

fn essential_columns(width: f32) -> i32 {
    let content = (width - 8.0).max(1.0);
    (((content + 6.0) / 58.0).floor() as i32).max(1)
}

/// Make the rows these ones, touching only what differs. Rows that are not
/// wanted are marked as leaving, and it returns whether any were just now.
fn update_rows(rows: &VecModel<TabItem>, wanted: Vec<TabItem>) -> bool {
    let mut leaving = false;
    for (i, mut row) in rows.iter().enumerate() {
        if !row.leaving && !wanted.iter().any(|w| w.id == row.id) {
            row.leaving = true;
            rows.set_row_data(i, row);
            leaving = true;
        }
    }
    let mut i = 0;
    for mut item in wanted {
        while rows.row_data(i).is_some_and(|r| r.leaving) {
            i += 1;
        }
        match rows.row_data(i) {
            Some(old) if old.id == item.id => {
                item.fresh = old.fresh;
                if old != item {
                    rows.set_row_data(i, item);
                }
            }
            _ => {
                // It may have been further down.
                let later = (i..rows.row_count()).find(|n| {
                    rows.row_data(*n)
                        .is_some_and(|r| r.id == item.id && !r.leaving)
                });
                item.fresh = later.is_none();
                if let Some(later) = later {
                    rows.remove(later);
                }
                rows.insert(i, item);
            }
        }
        i += 1;
    }
    leaving
}

fn kept_hit(choices: &[Choice], previous: Option<&Choice>) -> usize {
    previous
        .and_then(|choice| choices.iter().position(|c| c == choice))
        .unwrap_or(0)
}

fn name<'a>(title: &'a str, url: &'a str) -> &'a str {
    if title.is_empty() {
        words::short(url)
    } else {
        title
    }
}

fn letter(name: &str) -> String {
    let first = name.chars().find(|c| c.is_alphanumeric());
    first
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

/// Remove the logins of spaces that were deleted.
fn forget_removed_spaces(profile: &std::path::Path, state: &State) {
    for entry in std::fs::read_dir(profile).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let id = file.to_str().and_then(|n| n.strip_prefix("space-"));
        let Some(id) = id.and_then(|n| n.parse::<Id>().ok()) else {
            continue;
        };
        let is_folder = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_folder
            && !state.spaces.iter().any(|s| s.id == id)
            && let Err(error) = std::fs::remove_dir_all(entry.path())
        {
            eprintln!(
                "breadweb: could not remove {}: {error}",
                entry.path().display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: Id) -> TabItem {
        TabItem {
            id,
            ..Default::default()
        }
    }

    fn told(rows: &VecModel<TabItem>) -> Vec<(Id, bool, bool)> {
        rows.iter().map(|r| (r.id, r.fresh, r.leaving)).collect()
    }

    #[test]
    fn rows_come_and_go_beside_the_ones_that_stay() {
        let rows = VecModel::from(vec![tab(1), tab(2), tab(3)]);
        assert!(!update_rows(&rows, vec![tab(1), tab(4), tab(2), tab(3)]));
        assert_eq!(told(&rows)[1], (4, true, false));
        assert!(update_rows(&rows, vec![tab(1), tab(4), tab(3)]));
        assert_eq!(told(&rows)[2], (2, false, true));
        // One that comes back while its old row is still leaving.
        assert!(!update_rows(&rows, vec![tab(1), tab(4), tab(2), tab(3)]));
        let here: Vec<Id> = rows.iter().filter(|r| !r.leaving).map(|r| r.id).collect();
        assert_eq!(here, [1, 4, 2, 3]);
        assert_eq!(rows.row_count(), 5);
    }

    #[test]
    fn a_row_that_moves_is_not_new() {
        let rows = VecModel::from(vec![tab(1), tab(2), tab(3)]);
        assert!(!update_rows(&rows, vec![tab(3), tab(1), tab(2)]));
        let same = [(3, false, false), (1, false, false), (2, false, false)];
        assert_eq!(told(&rows), same);
    }

    #[test]
    fn pruning_at_startup_is_saved_so_a_crash_cannot_bring_tabs_back() {
        let mut state = State::default();
        let keep = state.add_tab("https://keep.test", None, true);
        let close = state.add_tab("https://close.test", None, true);
        state.tab_mut(keep).unwrap().pinned = true;
        state.show_tab(close);
        let (normal, saved) = reopened_state(state.clone(), false, false);
        assert_eq!(normal.space().tabs.len(), 1);
        assert_ne!(saved.as_ref(), Some(&normal));
        let file =
            std::env::temp_dir().join(format!("breadweb-reopen-{}.json", std::process::id()));
        normal.save(&file).unwrap();
        let back = State::load(&file).unwrap().unwrap();
        let (recovered, _) = reopened_state(back, false, true);
        assert_eq!(recovered.space().tabs.len(), 1);
        assert_eq!(recovered.space().tabs[0].url, "https://keep.test");
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn a_late_suggestion_keeps_the_selected_result() {
        let local = Choice::Go("https://local.test/".into());
        let choices = vec![
            Choice::Go("https://search.test/".into()),
            Choice::Go("https://other.test/".into()),
            local.clone(),
        ];
        assert_eq!(kept_hit(&choices, Some(&local)), 2);
        assert_eq!(
            kept_hit(&choices, Some(&Choice::Go("https://gone.test/".into()))),
            0
        );
        assert_eq!(kept_hit(&choices, None), 0);
    }

    #[test]
    fn the_desktop_entry_uses_an_unquoted_exec_and_lists_every_mime_type() {
        let entry = desktop_entry("/usr/local/share/breadweb-launcher/breadweb");
        assert!(
            entry.contains("\nExec=/usr/local/share/breadweb-launcher/breadweb %U\n"),
            "{entry}"
        );
        assert!(!entry.contains("Exec=\""), "{entry}");
        assert_eq!(
            DESKTOP_TEMPLATE
                .lines()
                .find_map(|line| line.strip_prefix("MimeType=")),
            Some(format!("{};", DESKTOP_MIME_TYPES.join(";"))).as_deref()
        );
    }

    #[test]
    fn the_packaged_desktop_entry_uses_the_installed_program() {
        assert!(DESKTOP_TEMPLATE.contains("\nExec=breadweb %U\n"));
        assert!(!DESKTOP_TEMPLATE.contains("Exec=\""), "{DESKTOP_TEMPLATE}");
    }

    #[test]
    fn paths_that_desktop_files_cannot_parse_become_a_launcher() {
        let root =
            std::env::temp_dir().join(format!("breadweb-desktop-entry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = root.join("Bread Ecosystem/breadweb");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        let data = root.join("data");
        let program = desktop_program(&data, &exe).unwrap();
        assert_eq!(
            program,
            data.join("breadweb-launcher/breadweb")
                .to_string_lossy()
                .into_owned()
        );
        assert_eq!(
            std::fs::read_link(&program)
                .unwrap()
                .canonicalize()
                .unwrap(),
            exe.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn plain_paths_are_used_directly_in_the_desktop_entry() {
        let path = Path::new("/home/breadway/.local/bin/breadweb");
        assert_eq!(
            desktop_program(Path::new("/tmp/unused"), path).unwrap(),
            path.to_string_lossy()
        );
        assert!(plain_exec_path(Path::new("/tmp/100% complete")).is_none());
        assert!(plain_exec_path(Path::new("/tmp/with space")).is_none());
    }

    #[test]
    fn a_data_folder_that_is_also_unsafe_is_reported() {
        let root = std::env::temp_dir().join(format!(
            "breadweb-desktop-entry-data-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let exe = root.join("Bread Ecosystem/breadweb");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        let data = root.join("data folder");
        let error = desktop_program(&data, &exe).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Other);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn installed_entries_ignore_relative_empty_and_local_paths() {
        let root =
            std::env::temp_dir().join(format!("breadweb-desktop-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("local");
        let system = root.join("system");
        let local_entry = data.join("applications").join(DESKTOP_FILE);
        let system_entry = system.join("applications").join(DESKTOP_FILE);
        std::fs::create_dir_all(local_entry.parent().unwrap()).unwrap();
        std::fs::create_dir_all(system_entry.parent().unwrap()).unwrap();
        std::fs::write(&local_entry, b"local").unwrap();
        std::fs::write(&system_entry, b"system").unwrap();
        let dirs =
            std::ffi::OsString::from(format!(":relative:{}:{}", data.display(), system.display()));
        assert_eq!(
            installed_desktop_entry_in(&data, &dirs),
            Some(system_entry.clone())
        );
        let only_local = std::ffi::OsString::from(format!(":relative:{}", data.display()));
        assert_eq!(installed_desktop_entry_in(&data, &only_local), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_installed_entry_removes_the_local_override() {
        let root =
            std::env::temp_dir().join(format!("breadweb-desktop-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("local");
        let local = data.join("applications").join(DESKTOP_FILE);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, b"stale").unwrap();
        let installed = root.join("system/applications").join(DESKTOP_FILE);
        install_desktop_entry_files(&data, Some(&installed), Path::new("/unused")).unwrap();
        assert!(!local.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn no_installed_entry_writes_a_parseable_local_entry() {
        let root =
            std::env::temp_dir().join(format!("breadweb-desktop-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("local");
        let exe = root.join("bin/breadweb");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"").unwrap();
        install_desktop_entry_files(&data, None, &exe).unwrap();
        let local = std::fs::read_to_string(data.join("applications").join(DESKTOP_FILE)).unwrap();
        assert!(
            local.contains(&format!("\nExec={} %U\n", exe.display())),
            "{local}"
        );
        assert!(!local.contains("Exec=\""), "{local}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn registering_the_default_browser_covers_every_mime_type() {
        let mut calls: Vec<(String, Vec<String>)> = Vec::new();
        register_defaults(|program, args| {
            calls.push((
                program.to_owned(),
                args.iter().map(|arg| (*arg).to_owned()).collect(),
            ));
            Ok(true)
        })
        .unwrap();
        assert_eq!(
            calls
                .first()
                .map(|(program, args)| (program.as_str(), args)),
            Some((
                "xdg-settings",
                &vec![
                    "set".to_owned(),
                    "default-web-browser".to_owned(),
                    DESKTOP_FILE.to_owned(),
                ]
            ))
        );
        assert_eq!(calls.len(), 1 + DESKTOP_MIME_TYPES.len());
        for mime in DESKTOP_MIME_TYPES {
            assert!(
                calls.iter().any(|(program, args)| program == "xdg-mime"
                    && args == &["default", DESKTOP_FILE, mime]),
                "{mime} was not registered: {calls:?}"
            );
        }
        let error = register_defaults(|program, _| Ok(program != "xdg-mime")).unwrap_err();
        assert!(error.to_string().contains("xdg-mime default"), "{error}");
    }

    #[test]
    fn pending_cache_file_keeps_private_contexts_out() {
        let mut pending = HashSet::new();
        pending.insert(CacheContext::Shared);
        pending.insert(CacheContext::Space(3));
        pending.insert(CacheContext::Space(4));
        pending.insert(CacheContext::Space(5));
        let file = pending_cache_file(&pending, |id| match id {
            3 => Some((true, false)),
            4 => Some((true, true)),
            _ => None,
        });
        assert!(file.shared);
        assert_eq!(file.spaces, vec![3]);
    }
}
