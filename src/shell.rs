//! The window around the pages: spaces, tabs, and what the keys do.
//!
//! Nothing here may stay borrowed while CEF is called, because CEF can call
//! back at once.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use cef::{RequestContext, RequestContextSettings, request_context_create_context};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel, platform::Key};

use crate::{
    Hit, Icons, MainWindow, MenuItem, SaveItem, SpaceItem, TabItem, Theme,
    gpu::Gpu,
    history::Searches,
    passkey::PasskeyFlow,
    passwords::Passwords,
    question::Typed,
    saves::{self, How, Save},
    state::{Id, State},
    web::{self, Event, Listener, Page},
    words::{self, Action},
};

/// What a line under the address field does.
#[derive(Clone)]
enum Choice {
    Go(String),
    Show(Id),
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
    Close,
    CloseOthers,
}

pub struct Shell {
    window: slint::Weak<MainWindow>,
    gpu: OnceCell<Rc<Gpu>>,
    profile: PathBuf,
    state: RefCell<State>,
    /// The tabs that have been opened since the start.
    pages: RefCell<HashMap<Id, Rc<Page>>>,
    /// Where the spaces with their own logins keep them.
    logins: RefCell<HashMap<Id, RequestContext>>,
    shown: Cell<Option<Id>>,
    closed: RefCell<Vec<(Id, String)>>,
    choices: RefCell<Vec<Choice>>,
    choice: Cell<usize>,
    /// What is typed is for a new tab, not the one that is shown.
    for_new_tab: Cell<bool>,
    /// The space that is being edited, if it is not a new one.
    editing: Cell<Option<Id>>,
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
    /// Search suggestions from Google for the text in the address field.
    suggestions: RefCell<Vec<String>>,
    suggest_text: RefCell<String>,
    suggest_turn: Cell<u64>,
    suggest_pending: Cell<u32>,
    suggest_timer: Timer,
    suggest_poll: Timer,
    /// Favicons by tab, and the ones still being looked for.
    favicons: RefCell<HashMap<Id, slint::Image>>,
    icon_candidates: RefCell<HashMap<Id, Vec<String>>>,
    icon_cache: RefCell<HashMap<String, slint::Image>>,
    icon_waiting: RefCell<HashSet<String>>,
    icon_failed: RefCell<HashSet<String>>,
    icon_timer: Timer,
    /// The newest is first.
    saves: RefCell<Vec<Save>>,
    save_rows: Rc<VecModel<SaveItem>>,
}

impl Shell {
    pub fn new(window: &MainWindow, profile: PathBuf) -> anyhow::Result<Rc<Self>> {
        let file = profile.join("spaces.json");
        let state = match State::load(&file) {
            Ok(Some(state)) => {
                forget_removed_spaces(&profile, &state);
                state
            }
            Ok(None) => {
                let mut state = State::default();
                state.add_tab("https://bos.breadway.dev", None, true);
                state
            }
            Err(error) => {
                let kept = profile.join("spaces.json.broken");
                eprintln!(
                    "breadweb: spaces.json: {error}. It is kept as {}",
                    kept.display()
                );
                std::fs::rename(&file, &kept)?;
                State::default()
            }
        };
        window.set_sidebar_width(state.sidebar_width.clamp(180.0, 480.0));
        window.set_essential_cols(essential_columns(state.sidebar_width));
        window.set_sidebar(state.sidebar_open);
        let passwords = Passwords::new(window, &profile);
        let passkeys = PasskeyFlow::new(window, &passwords);
        let searches = Searches::load(&profile);
        let shell = Rc::new(Self {
            window: window.as_weak(),
            gpu: OnceCell::new(),
            profile,
            state: RefCell::new(state),
            pages: RefCell::default(),
            logins: RefCell::default(),
            shown: Cell::default(),
            closed: RefCell::default(),
            choices: RefCell::default(),
            choice: Cell::default(),
            for_new_tab: Cell::default(),
            editing: Cell::default(),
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
            suggestions: RefCell::default(),
            suggest_text: RefCell::default(),
            suggest_turn: Cell::default(),
            suggest_pending: Cell::default(),
            suggest_timer: Timer::default(),
            suggest_poll: Timer::default(),
            favicons: RefCell::default(),
            icon_candidates: RefCell::default(),
            icon_cache: RefCell::default(),
            icon_waiting: RefCell::default(),
            icon_failed: RefCell::default(),
            icon_timer: Timer::default(),
            saves: RefCell::default(),
            save_rows: Rc::default(),
            find_first: Cell::default(),
        });
        window.set_menu_items(shell.menu_rows.clone().into());
        window.set_saves(shell.save_rows.clone().into());
        window.set_hits(shell.hits.clone().into());
        window.set_pinned(shell.pinned.clone().into());
        window.set_tabs(shell.tabs.clone().into());
        window.set_spaces(shell.spaces.clone().into());
        shell.connect(window);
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
        on!(on_new_tab, |shell| shell.act(Action::NewTab));
        on!(on_edit_address, |shell| shell.act(Action::Address));
        on!(on_new_space, |shell| shell.act(Action::NewSpace));
        on!(on_sidebar_resized, |shell, width| shell
            .sidebar_resized(width));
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
        on!(on_ask_closed, |shell| shell.close_panels());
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
        on!(on_find_closed, |shell| shell.close_find());
        on!(on_editor_closed, |shell| shell.close_panels());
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

    pub fn open(self: &Rc<Self>, url: &str) {
        self.state.borrow_mut().add_tab(url, None, true);
        self.show();
    }

    pub fn close_all(&self) {
        if let Err(error) = self.state.borrow().save(&self.profile.join("spaces.json")) {
            eprintln!("breadweb: could not save the spaces: {error}");
        }
        let pages: Vec<_> = self.pages.borrow_mut().drain().collect();
        for (_, page) in pages {
            page.close();
        }
        self.logins.borrow_mut().clear();
    }

    /// Show the tab that should be, opening it if it has not been yet.
    fn show(self: &Rc<Self>) {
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
            (tab, (space.id, space.own_logins))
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
                        self.listener(tab.id),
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
    }

    fn listener(self: &Rc<Self>, id: Id) -> Listener {
        let shell = Rc::downgrade(self);
        Rc::new(move |event| {
            let shell = shell.clone();
            // Later, when nothing is borrowed.
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(shell) = shell.upgrade() {
                    shell.heard(id, event);
                }
            });
        })
    }

    fn logins(&self, space: Id) -> Option<RequestContext> {
        if let Some(logins) = self.logins.borrow().get(&space) {
            return Some(logins.clone());
        }
        let folder = self.profile.join(format!("space-{space}"));
        let settings = RequestContextSettings {
            cache_path: folder.to_str()?.into(),
            ..Default::default()
        };
        let logins = request_context_create_context(Some(&settings), None)?;
        self.logins.borrow_mut().insert(space, logins.clone());
        Some(logins)
    }

    fn heard(self: &Rc<Self>, id: Id, event: Event) {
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
                    tab.url = url;
                }
            }
            Event::Icons(urls) => {
                self.icon_candidates.borrow_mut().insert(id, urls);
                self.advance_icons(id);
            }
            Event::Title(title) => {
                if let Some(tab) = self.state.borrow_mut().tab_mut(id) {
                    tab.title = title;
                }
            }
            Event::Loading => {}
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
                page.listen(self.listener(tab));
                return self.show();
            }
            Event::Menu { x, y, lines } => {
                if self.shown.get() == Some(id) {
                    self.open_menu(id, x, y, lines);
                }
                return;
            }
            Event::Saving(save) => return self.saving(save),
            Event::Passkey(message) => {
                let page = self.pages.borrow().get(&id).cloned();
                if let Some(page) = page {
                    self.passkeys.handle(&page, message);
                }
                return;
            }
            Event::DevtoolsEvent { method, params } => {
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
                if let Some(page) = page {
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
            Event::Closed => return self.close_tab(id),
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
        let home = self.state.borrow().home_of(id).map(|s| s.id);
        let gone = self.state.borrow_mut().remove_tab(id);
        if let (Some(home), Some(tab)) = (home, gone) {
            let mut closed = self.closed.borrow_mut();
            closed.push((home, tab.url));
            if closed.len() > 50 {
                closed.remove(0);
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
        let url = tab.url.clone();
        let space = state.space();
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
        let many_tabs = state.space().tabs.len() > 1;
        drop(state);
        let has_url = !url.is_empty();
        let actions = vec![
            TabAction::Essentials,
            TabAction::Reload,
            TabAction::Duplicate,
            TabAction::Copy(url.clone()),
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
                label: "Unload tab".into(),
                enabled: loaded && !active,
                apart: true,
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

    fn unload_page(&self, id: Id) {
        let page = self.pages.borrow_mut().remove(&id);
        if let Some(page) = page {
            page.hide();
            page.close();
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
                let file = self.profile.join("spaces.json");
                if let Err(error) = self.state.borrow().save(&file) {
                    eprintln!("breadweb: could not save the spaces: {error}");
                }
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
                if !active {
                    self.unload_page(id);
                    self.refresh();
                }
            }
            TabAction::UnloadOthers => {
                let others: Vec<Id> = {
                    let state = self.state.borrow();
                    state
                        .space()
                        .tabs
                        .iter()
                        .map(|t| t.id)
                        .filter(|other| *other != id)
                        .collect()
                };
                for other in others {
                    self.unload_page(other);
                }
                self.refresh();
            }
            TabAction::Close => self.leave_tab(id),
            TabAction::CloseOthers => {
                let others: Vec<Id> = {
                    let state = self.state.borrow();
                    state
                        .space()
                        .tabs
                        .iter()
                        .map(|t| t.id)
                        .filter(|other| *other != id)
                        .collect()
                };
                for other in others {
                    self.close_tab(other);
                }
                self.show_tab(id);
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
            self.close_menu();
            if let Some(action) = actions.get(i).cloned() {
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
            Some(choice) => {
                let page = self.pages.borrow().get(&tab).cloned();
                if let Some(page) = page {
                    page.choose(choice);
                }
            }
        }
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
        let to = (1..=count)
            .map(|n| (from + n * by).rem_euclid(count))
            .find(|i| menu.1.get(*i as usize).is_none_or(|l| l.enabled));
        window.set_menu_hit(to.unwrap_or(-1));
    }

    fn saving(&self, save: Save) {
        let mut saves = self.saves.borrow_mut();
        match saves.iter_mut().find(|s| s.path == save.path) {
            Some(old) => *old = save,
            // One that was dismissed is still told about once, as it stops.
            None if save.how == How::Failed => return,
            None => saves.insert(0, save),
        }
        drop(saves);
        self.draw_saves();
    }

    fn draw_saves(&self) {
        let saves = self.saves.borrow();
        let items = saves.iter().take(4).map(|s| SaveItem {
            name: s.name().into(),
            note: s.note().into(),
            progress: s.progress(),
            running: s.how == How::Running,
            done: s.how == How::Done,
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
        if let Some(save) = self.saves.borrow().get(i).filter(|s| s.how == How::Done) {
            saves::show(&save.path);
        }
    }

    fn show_save(&self, i: usize) {
        if let Some(folder) = self.saves.borrow().get(i).and_then(|s| s.path.parent()) {
            saves::show(folder);
        }
    }

    /// Take a file off the list, and stop it if it is not finished.
    fn dismiss_save(&self, i: usize) {
        if i >= self.saves.borrow().len() {
            return;
        }
        let save = self.saves.borrow_mut().remove(i);
        if save.how == How::Running {
            web::stop_saving(&save.path);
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
        let page = self.pages.borrow().get(&id).cloned();
        if !page.is_some_and(|p| p.leave()) {
            self.close_tab(id);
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
        self.favicons.borrow_mut().remove(&id);
        self.icon_candidates.borrow_mut().remove(&id);
        let page = self.pages.borrow_mut().remove(&id);
        if let Some(page) = page {
            page.hide();
            page.close();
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
                    page.paste();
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
        }
        if asking || window.get_editor_open() {
            if is(Key::Escape) {
                self.close_panels();
                return true;
            }
            if is(Key::Return) && asking {
                self.choose(self.choice.get());
                return true;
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
                let last = self.closed.borrow_mut().pop();
                if let Some((space, url)) = last {
                    {
                        let mut state = self.state.borrow_mut();
                        if state.find_space(space).is_some() {
                            state.active = space;
                        }
                        state.add_tab(&url, None, true);
                    }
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
                let file = self.profile.join("spaces.json");
                if let Err(error) = self.state.borrow().save(&file) {
                    eprintln!("breadweb: could not save the spaces: {error}");
                }
            }
            Action::Reload => {
                if let Some(page) = page {
                    page.reload();
                }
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
                    page.zoom(by);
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

    pub fn sidebar_resized(self: &Rc<Self>, width: f32) {
        let width = width.clamp(180.0, 480.0);
        self.state.borrow_mut().sidebar_width = width;
        if let Some(window) = self.window.upgrade() {
            if (window.get_sidebar_width() - width).abs() > 0.01 {
                window.set_sidebar_width(width);
            }
            window.set_essential_cols(essential_columns(width));
        }
        self.save_soon();
    }

    pub fn sidebar_toggled(self: &Rc<Self>) {
        if let Some(window) = self.window.upgrade() {
            let open = !window.get_sidebar();
            window.set_sidebar(open);
            window.set_peek(false);
            self.state.borrow_mut().sidebar_open = open;
            self.save_soon();
        }
    }

    fn save_soon(self: &Rc<Self>) {
        let shell = Rc::downgrade(self);
        self.saving.start(
            TimerMode::SingleShot,
            Duration::from_millis(400),
            move || {
                let Some(shell) = shell.upgrade() else { return };
                let file = shell.profile.join("spaces.json");
                if let Err(error) = shell.state.borrow().save(&file) {
                    eprintln!("breadweb: could not save the spaces: {error}");
                }
            },
        );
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
        if query.is_empty() || !words::target(text).is_some_and(|(_, search)| search) {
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
                *self.suggestions.borrow_mut() = list;
                let text = self.suggest_text.borrow().clone();
                self.render_hits(&text);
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
        let trimmed = text.trim();
        let target = words::target(text);
        if let Some((url, search)) = &target {
            hits.push(Hit {
                icon: if *search { "search" } else { "globe" }.into(),
                title: if *search { trimmed } else { words::short(url) }.into(),
                note: if *search { "Google" } else { "" }.into(),
            });
            choices.push(Choice::Go(url.clone()));
        }
        if trimmed.is_empty() {
            for prior in self.searches.borrow().terms() {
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
            for prior in self.searches.borrow().terms() {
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
                        note: "Google suggestion".into(),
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

    fn choose(self: &Rc<Self>, i: usize) {
        let choice = self.choices.borrow().get(i).cloned();
        match choice {
            None => {}
            Some(Choice::Show(id)) => self.show_tab(id),
            Some(Choice::Go(url)) => {
                if let Some(query) = words::searched(&url) {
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

    fn edit(&self, id: Option<Id>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.close_panels();
        self.editing.set(id);
        let mut state = self.state.borrow_mut();
        window.set_editor_can_delete(id.is_some() && state.spaces.len() > 1);
        let icons = window.global::<Icons>().get_spaces();
        let unused = icons
            .iter()
            .find(|i| state.spaces.iter().all(|s| s.icon != i.as_str()))
            .unwrap_or_else(|| "globe".into());
        let space = id.and_then(|id| state.find_space(id));
        window.set_editor_new(space.is_none());
        window.set_editor_name(space.as_ref().map_or("", |s| s.name.as_str()).into());
        window.set_editor_icon(space.as_ref().map_or(unused, |s| s.icon.as_str().into()));
        window.set_editor_own_logins(space.is_some_and(|s| s.own_logins));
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
        let mut reopen = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            match self.editing.get().and_then(|id| state.find_space(id)) {
                Some(space) => {
                    space.name = name.into();
                    space.icon = icon.into();
                    if space.own_logins != own {
                        space.own_logins = own;
                        reopen = space.tabs.iter().map(|t| t.id).collect();
                    }
                }
                None => {
                    state.add_space(name, &icon, own);
                }
            }
        }
        for id in reopen {
            self.close_page(id);
        }
        self.close_panels();
        self.show();
    }

    fn delete_space(self: &Rc<Self>) {
        if let Some(id) = self.editing.take() {
            let tabs = self.state.borrow_mut().remove_space(id);
            for tab in tabs {
                self.close_page(tab);
            }
            self.closed.borrow_mut().retain(|(space, _)| *space != id);
            // Its folder is still in use, so it goes at the next start.
            self.logins.borrow_mut().remove(&id);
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
        let tab = space.active.and_then(|id| state.tab(id));
        window.set_page_title(tab.map_or("", |t| name(&t.title, &t.url)).into());
        window.set_page_address(tab.map_or("", |t| words::short(&t.url)).into());
        window.set_has_page(tab.is_some());
        let page = tab.and_then(|t| pages.get(&t.id));
        let (back, forward) = page.map_or((false, false), |p| p.ways());
        window.set_page_loading(page.is_some_and(|p| p.loading()));
        window.set_page_progress(page.map_or(0.0, |p| p.progress()));
        window.set_can_go_back(back);
        window.set_can_go_forward(forward);

        drop(pages);
        drop(state);
        self.show_question(&window);

        let shell = Rc::downgrade(self);
        let soon = Duration::from_secs(1);
        self.saving.start(TimerMode::SingleShot, soon, move || {
            let Some(shell) = shell.upgrade() else { return };
            let file = shell.profile.join("spaces.json");
            if let Err(error) = shell.state.borrow().save(&file) {
                eprintln!("breadweb: could not save the spaces: {error}");
            }
        });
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
}
