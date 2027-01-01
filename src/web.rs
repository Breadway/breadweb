//! One page: CEF draws it, and what the user does is sent to it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};

use cef::{rc::Rc, *};

use slint::{ComponentHandle, Timer, winit_030::WinitWindowAccessor};

use crate::adblock;
use crate::fields::{self, Field, PasskeyMsg, Used};
use crate::files::{self, Ask, Want};
use crate::question::{self, Kind, Question, Typed};
use crate::saves::{self, How, Save};
use crate::sponsor;
use crate::{
    MainWindow,
    gpu::{Frames, Gpu},
    keys,
};

thread_local! {
    /// Pages that CEF has not let go of.
    static OPEN: Cell<usize> = const { Cell::new(0) };
    /// Pages by number, for calls that come from other threads.
    static PAGES: RefCell<HashMap<u64, std::rc::Weak<Page>>> = RefCell::default();
    static DARK: Cell<bool> = const { Cell::new(true) };
    static SEQTA_DARK: Cell<bool> = const { Cell::new(false) };
    static FRAMES: Cell<u64> = const { Cell::new(0) };
    /// Since when a frame has been waiting for the window to be drawn.
    static WAITING: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// CEF must not be stopped before this is 0.
pub fn open_pages() -> usize {
    OPEN.get()
}

pub fn frames() -> u64 {
    FRAMES.get()
}

thread_local! {
    /// How to stop the files that are being saved.
    static SAVING: RefCell<HashMap<std::path::PathBuf, DownloadItemCallback>> = RefCell::default();
    /// Files whose name is chosen, before CEF tells us the item has started.
    static RESERVED: RefCell<HashSet<std::path::PathBuf>> = RefCell::default();
}

/// Close the pages that only stay for their downloads.
pub fn close_leftovers() {
    let all: Vec<_> = PAGES.with_borrow(|all| all.values().filter_map(|p| p.upgrade()).collect());
    for page in all.into_iter().filter(|p| p.closing.get()) {
        page.close_now();
    }
}

pub fn stop_saving(path: &std::path::Path) {
    let stop = SAVING.with_borrow_mut(|all| all.remove(path));
    if let Some(stop) = stop {
        stop.cancel();
    }
}

pub fn pause_saving(path: &std::path::Path) {
    let stop = SAVING.with_borrow(|all| all.get(path).cloned());
    if let Some(stop) = stop {
        stop.pause();
    }
}

pub fn resume_saving(path: &std::path::Path) {
    let stop = SAVING.with_borrow(|all| all.get(path).cloned());
    if let Some(stop) = stop {
        stop.resume();
    }
}

/// Apply browser settings that affect pages.
pub fn apply_settings(settings: &crate::settings::Settings) {
    adblock::set_enabled(settings.block_ads);
    adblock::set_allowed(settings.ads_allowed.clone());
    adblock::set_dnt(settings.do_not_track);
    sponsor::set_enabled(settings.sponsorblock);
    SEQTA_DARK.set(settings.seqta_dark);
    saves::set_folder(settings.downloads.clone());
    DARK.set(settings.dark_sites);
    let pages: Vec<_> =
        PAGES.with_borrow(|all| all.values().filter_map(|page| page.upgrade()).collect());
    for page in pages {
        page.sponsor_enabled(settings.sponsorblock);
    }
}

/// Hand fetched SponsorBlock segments to the page that asked for them.
pub fn deliver_sponsor(number: u64, video: &str, segments: &serde_json::Value) {
    let page = PAGES.with_borrow(|all| all.get(&number)?.upgrade());
    if let Some(page) = page {
        page.sponsor_segments(video, segments);
    }
}

/// The logins shared by spaces without their own.
pub fn shared_context() -> Option<RequestContext> {
    request_context_get_global_context()
}

/// Forget the cookies stored by this context.
pub fn delete_cookies(context: &RequestContext) {
    if let Some(cookies) = context.cookie_manager(None) {
        cookies.delete_cookies(None, None, None);
    }
}

wrap_completion_callback! {
    struct CacheCleared;

    impl CompletionCallback {}
}

wrap_task! {
    struct ClearCache {
        context: RequestContext,
    }

    impl Task {
        fn execute(&self) {
            let mut done = CacheCleared::new();
            self.context.clear_http_cache(Some(&mut done));
        }
    }
}

/// Forget the HTTP cache stored by this context, from CEF's own event loop.
pub fn clear_cache(context: &RequestContext) {
    let mut task = ClearCache::new(context.clone());
    post_task(ThreadId::UI, Some(&mut task));
}

/// What a line in the right-click menu does.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// Open the password panel.
    Passwords,
    Open {
        url: String,
        show: bool,
    },
    CopyText(String),
    /// Keep this as a note, with where it is from.
    Note {
        text: String,
        /// A link, and not the page itself.
        link: bool,
        url: String,
    },
    Save(String),
    SavePage,
    Back,
    Forward,
    Reload,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    PastePlain,
    SelectAll,
    /// Put this word in place of the one that is spelled wrong.
    Spell(String),
    Learn(String),
}

pub struct Line {
    pub label: String,
    pub choice: Choice,
    pub enabled: bool,
    /// It starts a new group.
    pub apart: bool,
}

/// The window was drawn, so it can be seen.
pub fn drawn() {
    WAITING.set(None);
}

/// A window that is not drawn for this long is on another workspace or covered.
const UNSEEN: std::time::Duration = std::time::Duration::from_millis(500);

/// What a page tells the window around it.
pub enum Event {
    Address(String),
    Title(String),
    Loading,
    Open {
        url: String,
        show: bool,
    },
    /// The page opened a window, which is to be a tab. They can talk to each
    /// other, as sites that log in through a popup need.
    Popup {
        page: std::rc::Rc<Page>,
        show: bool,
    },
    /// Which match is shown, and how many there are.
    Found(i32, i32),
    /// A video or game wants the whole screen, or is done with it.
    Fullscreen(bool),
    /// The right-click menu, and where it is.
    Menu {
        x: i32,
        y: i32,
        lines: Vec<Line>,
    },
    Saving(Save),
    /// A login field got the keyboard, or something else did.
    Field(Option<Field>),
    /// A login form was sent.
    Used(Used),
    /// The page copied or cut this text.
    Copied(String),
    /// A passkey request, or its answer.
    Passkey(PasskeyMsg),
    /// Where the page's favicon is.
    Icons(Vec<String>),
    /// The page started or stopped making sound.
    Audio(bool),
    /// Something happened in the browser's debugging protocol.
    Devtools {
        method: String,
        params: serde_json::Value,
    },
    /// It has something to ask, or no longer does.
    Asks,
    /// The user chose to stay on the page.
    Stayed,
    Notice(String),
    /// The page closed itself.
    Closed,
    Zoomed(f64),
}

pub type Listener = std::rc::Rc<dyn Fn(Event)>;
type DevtoolsReply = Box<dyn FnOnce(Result<serde_json::Value, String>)>;

pub struct Page {
    window: slint::Weak<MainWindow>,
    gpu: std::rc::Rc<Gpu>,
    listener: RefCell<Option<Listener>>,
    /// What happened before anyone listened.
    untold: RefCell<Vec<Event>>,
    popup: bool,
    pub number: u64,
    questions: RefCell<VecDeque<Question>>,
    /// Asked to close, which it may refuse.
    leaving: Cell<bool>,
    browser: RefCell<Option<Browser>>,
    size: Cell<(i32, i32)>,
    scale: Cell<f32>,
    /// The size of the screen that the window is on.
    screen: Cell<Option<(i32, i32)>>,
    /// The mouse buttons that are held.
    buttons: Cell<u32>,
    clicks: Cell<Clicks>,
    /// A page drag that has not dropped or ended yet.
    drag: RefCell<Option<Dragging>>,
    /// Invalidates pending file transfers when a tab changes or navigates.
    pub file_epoch: Cell<u64>,
    /// A page asked to copy, and is still waiting for the answer to that.
    copying: Cell<bool>,
    /// Messages from Chromium's own debugging protocol, and their numbers.
    devtools: RefCell<Option<Registration>>,
    devtools_next: Cell<i32>,
    devtools_waiting: RefCell<HashMap<i32, DevtoolsReply>>,
    /// The secret the passkey helper in the page expects with an answer.
    passkey_token: RefCell<String>,
    shown: Cell<bool>,
    closing: Cell<bool>,
    /// What it is still downloading, which ends when the page does.
    saving: RefCell<HashMap<std::path::PathBuf, Save>>,
    /// Told to stop drawing, because the window cannot be seen.
    paused: Cell<bool>,
    muted: Cell<bool>,
    /// Nothing it is allowed is remembered.
    private: Cell<bool>,
    loading: Cell<bool>,
    progress: Cell<f32>,
    ways: Cell<(bool, bool)>,
    cursor: Cell<i32>,
    frames: Frames,
    popup_frames: Frames,
    /// The zoom factor the page is showing, where 1 is normal.
    zoom: Cell<f64>,
    /// The last frame, to show at once when the tab is chosen again.
    picture: RefCell<slint::Image>,
}

#[derive(Clone, Copy, Default)]
struct Clicks {
    at: Option<std::time::Instant>,
    x: i32,
    y: i32,
    count: i32,
}

struct Dragging {
    data: DragData,
    ops: DragOperationsMask,
    entered: bool,
}

impl Page {
    fn new(
        window: slint::Weak<MainWindow>,
        gpu: std::rc::Rc<Gpu>,
        popup: bool,
    ) -> std::rc::Rc<Self> {
        thread_local! {
            static NEXT: Cell<u64> = const { Cell::new(0) };
        }
        let number = NEXT.replace(NEXT.get() + 1);
        let page = std::rc::Rc::new(Self {
            window,
            gpu,
            listener: RefCell::default(),
            untold: RefCell::default(),
            popup,
            number,
            questions: RefCell::default(),
            copying: Cell::default(),
            devtools: RefCell::default(),
            devtools_next: Cell::new(1),
            devtools_waiting: RefCell::default(),
            passkey_token: RefCell::default(),
            leaving: Cell::default(),
            browser: RefCell::default(),
            size: Cell::new((1280, 800)),
            scale: Cell::new(1.0),
            screen: Cell::default(),
            buttons: Cell::default(),
            clicks: Cell::default(),
            drag: RefCell::default(),
            file_epoch: Cell::default(),
            shown: Cell::default(),
            closing: Cell::default(),
            saving: RefCell::default(),
            paused: Cell::default(),
            muted: Cell::default(),
            private: Cell::default(),
            loading: Cell::new(true),
            progress: Cell::new(0.1),
            ways: Cell::default(),
            cursor: Cell::default(),
            frames: Frames::default(),
            popup_frames: Frames::default(),
            zoom: Cell::new(1.0),
            picture: RefCell::default(),
        });
        PAGES.with_borrow_mut(|all| all.insert(number, std::rc::Rc::downgrade(&page)));
        page.measure();
        page
    }

    fn ask(&self, question: Question) {
        self.questions.borrow_mut().push_back(question);
        self.tell(Event::Asks);
    }

    /// Take back the questions that these are.
    fn withdraw(&self, which: impl Fn(Kind) -> bool) {
        let all = self.questions.take();
        let (gone, stay): (VecDeque<_>, _) = all.into_iter().partition(|q| which(q.kind));
        *self.questions.borrow_mut() = stay;
        if !gone.is_empty() {
            drop(gone);
            self.tell(Event::Asks);
        }
    }

    /// Look at the question that is first in line.
    pub fn question<T>(&self, look: impl FnOnce(&Question) -> T) -> Option<T> {
        self.questions.borrow().front().map(look)
    }

    pub fn answer(&self, id: u64, typed: Option<Typed>) {
        let first = self.questions.borrow().front().map(|q| q.id);
        if first == Some(id) {
            let question = self.questions.borrow_mut().pop_front();
            if let Some(question) = question {
                question.answer(typed);
            }
            self.tell(Event::Asks);
        }
    }

    pub fn leaving(&self) -> bool {
        self.leaving.get()
    }

    /// Close, unless the page has unsaved work and the user stays. A page that
    /// does not answer closes the second time. False if there is nothing open.
    pub fn leave(&self) -> bool {
        let Some(host) = self.host() else {
            return false;
        };
        let again = self.leaving.replace(true) && self.questions.borrow().is_empty();
        host.close_browser(again.into());
        true
    }

    fn client(page: &std::rc::Rc<Self>) -> Client {
        PageClient::new(
            page.clone(),
            PageRender::new(page.clone()),
            PageDisplay::new(page.clone()),
            PageLife::new(page.clone()),
            PageLoad::new(page.clone()),
            PageRequests::new(page.clone(), page.number),
            PageDialogs::new(page.clone()),
            PagePermissions::new(page.clone()),
            PageFinds::new(page.clone()),
            PageMenus::new(page.clone()),
            PageFiles::new(),
            PageSaves::new(page.clone()),
        )
    }

    /// Hear what happens from now on, and what already has.
    pub fn listen(&self, listener: Listener) {
        *self.listener.borrow_mut() = Some(listener);
        let untold = self.untold.take();
        for event in untold {
            self.tell(event);
        }
    }

    fn tell(&self, event: Event) {
        // Only its downloads still matter once its tab is gone.
        if self.closing.get() && !matches!(event, Event::Saving(_)) {
            return;
        }
        let listener = self.listener.borrow().clone();
        match listener {
            Some(listener) => listener(event),
            None => self.untold.borrow_mut().push(event),
        }
    }

    pub fn open(
        window: slint::Weak<MainWindow>,
        gpu: std::rc::Rc<Gpu>,
        url: &str,
        logins: Option<&mut RequestContext>,
        private: bool,
        listener: Listener,
    ) -> std::rc::Rc<Self> {
        let page = Self::new(window, gpu, false);
        page.set_private(private);
        page.listen(listener);
        let info = WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: 1,
            ..Default::default()
        };
        let settings = BrowserSettings {
            windowless_frame_rate: 60,
            background_color: 0xffff_ffff,
            ..Default::default()
        };
        let mut client = Self::client(&page);
        let started = browser_host_create_browser(
            Some(&info),
            Some(&mut client),
            Some(&url.into()),
            Some(&settings),
            fields::told().as_mut(),
            logins,
        );
        if started == 1 {
            OPEN.set(OPEN.get() + 1);
        } else {
            eprintln!("breadweb: CEF did not open {url}");
        }
        page
    }

    fn pause(&self) {
        if self.shown.get()
            && !self.paused.replace(true)
            && let Some(host) = self.host()
        {
            host.was_hidden(1);
        }
    }

    pub fn paused(&self) -> bool {
        self.paused.get()
    }

    /// Draw again, if it was paused.
    pub fn resume(&self) {
        if self.paused.replace(false)
            && self.shown.get()
            && let Some(host) = self.host()
        {
            host.was_hidden(0);
        }
    }

    pub fn show(&self) {
        self.shown.set(true);
        self.paused.set(false);
        WAITING.set(None);
        if let Some(window) = self.window.upgrade() {
            window.set_page(self.picture.borrow().clone());
            window.set_page_cursor(self.cursor.get());
        }
        if let Some(host) = self.host() {
            host.was_hidden(0);
            host.set_focus(1);
        }
        self.resized();
    }

    pub fn hide(&self) {
        self.file_epoch.set(self.file_epoch.get() + 1);
        self.shown.set(false);
        self.paused.set(false);
        self.buttons.set(0);
        self.drag.borrow_mut().take();
        if let Some(window) = self.window.upgrade() {
            window.set_popup_open(false);
            window.set_popup(Default::default());
        }
        if let Some(host) = self.host() {
            host.set_focus(0);
            host.was_hidden(1);
        }
        // Only the picture is needed until it is shown again.
        self.frames.clear();
        self.popup_frames.clear();
    }

    pub fn go(&self, url: &str) {
        let frame = self.browser.borrow().as_ref().and_then(|b| b.main_frame());
        if let Some(frame) = frame {
            frame.load_url(Some(&url.into()));
        }
    }

    fn browser(&self) -> Option<Browser> {
        self.browser.borrow().clone()
    }

    pub fn reload(&self) {
        if let Some(browser) = self.browser() {
            browser.reload();
        }
    }

    pub fn reload_hard(&self) {
        if let Some(browser) = self.browser() {
            browser.reload_ignore_cache();
        }
    }

    pub fn back(&self) {
        if let Some(browser) = self.browser() {
            browser.go_back();
        }
    }

    pub fn forward(&self) {
        if let Some(browser) = self.browser() {
            browser.go_forward();
        }
    }

    /// Look for text, or stop if there is none.
    pub fn find(&self, text: &str, forward: bool, again: bool) {
        let Some(host) = self.host() else { return };
        if text.is_empty() {
            host.stop_finding(1);
            self.tell(Event::Found(0, 0));
        } else {
            host.find(Some(&text.into()), forward.into(), 0, again.into());
        }
    }

    /// Leaves what was found selected.
    pub fn stop_finding(&self) {
        if let Some(host) = self.host() {
            host.stop_finding(0);
        }
    }

    pub fn zoom_level(&self) -> f64 {
        self.zoom.get()
    }

    /// Changes the zoom from where it is now, and tells the window so it can
    /// be remembered for this site.
    pub fn zoom(&self, by: i32) {
        let current = self.zoom_level();
        let next = if by == 0 {
            1.0
        } else if by > 0 {
            (current * 1.1).min(5.0)
        } else {
            (current / 1.1).max(0.25)
        };
        self.set_zoom(next);
        self.tell(Event::Zoomed(next));
    }

    /// Takes a factor, where 1 is normal. Chromium counts in steps of 1.2 times.
    pub fn set_zoom(&self, factor: f64) {
        let factor = factor.clamp(0.25, 5.0);
        self.zoom.set(factor);
        if let Some(host) = self.host() {
            host.set_zoom_level(factor.ln() / 1.2_f64.ln());
        }
    }

    pub fn stop(&self) {
        if let Some(browser) = self.browser() {
            browser.stop_load();
        }
    }

    pub fn is_private(&self) -> bool {
        self.private.get()
    }

    pub fn set_private(&self, private: bool) {
        self.private.set(private);
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.set(muted);
        if let Some(host) = self.host() {
            host.set_audio_muted(muted.into());
        }
    }

    pub fn print(&self) {
        if let Some(host) = self.host() {
            host.print();
        }
    }

    /// A clean reading view, toggled by a second call.
    pub fn reader(&self) {
        const SCRIPT: &str = r#"(function () {
            var finish = function (holder) {
                var before = window.__breadwebReaderFocus;
                holder.remove();
                document.body.inert = false;
                document.removeEventListener('keydown', onKey, true);
                window.__breadwebReaderFocus = null;
                if (before && before.focus && document.contains(before)) before.focus();
            };
            var onKey = function (event) {
                if (event.key === 'Escape') {
                    event.preventDefault();
                    event.stopPropagation();
                    var open = document.getElementById('breadweb-reader');
                    if (open) finish(open);
                }
            };
            var old = document.getElementById('breadweb-reader');
            if (old) { finish(old); return; }
            var source = document.querySelector('article') || document.querySelector('main') || document.body;
            window.__breadwebReaderFocus = document.activeElement;
            var holder = document.createElement('div');
            holder.id = 'breadweb-reader';
            holder.tabIndex = -1;
            holder.setAttribute('role', 'dialog');
            holder.setAttribute('aria-label', 'Reader mode');
            holder.style.cssText = 'position:fixed;inset:0;z-index:2147483647;overflow:auto;background:#f7f4ee;color:#1f1d1a;font:20px/1.65 Georgia,serif;padding:48px 16px;box-sizing:border-box';
            var col = document.createElement('div');
            col.style.cssText = 'max-width:720px;margin:0 auto';
            var close = document.createElement('button');
            close.textContent = 'Close reader';
            close.style.cssText = 'float:right;font:13px sans-serif;padding:6px 10px;border-radius:8px;border:1px solid #c9c0b2;background:#fff;cursor:pointer';
            close.onclick = function () { finish(holder); };
            col.appendChild(close);
            var title = document.createElement('h1');
            title.textContent = document.title;
            title.style.cssText = 'font-size:30px;line-height:1.25;margin:0 0 20px';
            col.appendChild(title);
            var copy = source.cloneNode(true);
            copy.querySelectorAll('script,style,nav,header,footer,aside,form,iframe,button').forEach(function (n) { n.remove(); });
            copy.querySelectorAll('*').forEach(function (n) { n.removeAttribute('style'); n.removeAttribute('class'); n.removeAttribute('id'); });
            var body = document.createElement('div');
            body.style.cssText = 'font-size:20px;line-height:1.65';
            body.innerHTML = copy.innerHTML;
            col.appendChild(body);
            holder.appendChild(col);
            document.documentElement.appendChild(holder);
            document.body.inert = true;
            document.addEventListener('keydown', onKey, true);
            close.focus();
        })();"#;
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&SCRIPT.into()), None, 0);
        }
    }

    pub fn sponsor_enabled(&self, on: bool) {
        let script =
            format!("window.__breadwebSponsorEnabled && window.__breadwebSponsorEnabled({on});");
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&script.as_str().into()), None, 0);
        }
    }

    pub fn sponsor_segments(&self, video: &str, segments: &serde_json::Value) {
        let video = serde_json::to_string(video).unwrap_or_else(|_| "\"\"".into());
        let script = format!(
            "window.__breadwebSponsor && window.__breadwebSponsor({video}, {});",
            segments
        );
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&script.as_str().into()), None, 0);
        }
    }

    /// Save the page as an MHTML archive into Downloads.
    pub fn save_page(&self) {
        let title = self
            .window
            .upgrade()
            .map(|window| window.get_page_title().to_string())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "page".to_owned());
        let name = format!("{}.mhtml", title.trim());
        let page = PAGES.with_borrow(|all| all.get(&self.number).and_then(|p| p.upgrade()));
        self.devtools_call(
            "Page.captureSnapshot",
            serde_json::json!({"format": "mhtml"}),
            move |result| {
                let Some(page) = page else { return };
                let result = match result {
                    Ok(result) => result,
                    Err(error) => {
                        page.tell(Event::Notice(format!("Could not save page: {error}")));
                        return;
                    }
                };
                let Some(data) = result.get("data").and_then(|d| d.as_str()) else {
                    page.tell(Event::Notice("Could not save page".into()));
                    return;
                };
                let folder = saves::folder();
                if let Err(error) = std::fs::create_dir_all(&folder) {
                    page.tell(Event::Notice(format!("Could not save page: {error}")));
                    return;
                }
                let path = saves::place(&folder, &name, |p| p.exists());
                match std::fs::write(&path, data) {
                    Ok(()) => page.tell(Event::Notice(format!("Saved {}", path.display()))),
                    Err(error) => page.tell(Event::Notice(format!("Could not save page: {error}"))),
                }
            },
        );
    }

    /// Copy the selection of the frame with the keyboard, cutting it if asked.
    pub fn copy_selection(&self, cut: bool) {
        let Some(frame) = self
            .browser()
            .and_then(|b| b.focused_frame().or_else(|| b.main_frame()))
        else {
            return;
        };
        self.copying.set(true);
        let cut = if cut { "true" } else { "false" };
        let script = format!("window.__breadwebClip && window.__breadwebClip({cut})");
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }

    /// Paste what the desktop's clipboard holds into the field with the keyboard.
    pub fn paste(&self) {
        self.paste_from_clipboard(true);
    }

    pub fn paste_plain(&self) {
        self.paste_from_clipboard(false);
    }

    fn paste_from_clipboard(&self, allow_image: bool) {
        let number = self.number;
        std::thread::spawn(move || {
            let Some(clip) = crate::clipboard::read() else {
                return;
            };
            if !allow_image && !matches!(clip, crate::clipboard::Clip::Text(_)) {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                let page = PAGES.with_borrow(|all| all.get(&number).and_then(|w| w.upgrade()));
                if let Some(page) = page {
                    match clip {
                        crate::clipboard::Clip::Text(text) => page.insert(&text),
                        crate::clipboard::Clip::Image { bytes, mime } if allow_image => {
                            page.insert_image(&bytes, mime)
                        }
                        crate::clipboard::Clip::Image { .. } => {}
                    }
                }
            });
        });
    }

    fn clipboard_api(self: &std::rc::Rc<Self>, payload: &str) {
        let Ok(request) = serde_json::from_str::<serde_json::Value>(payload) else {
            return;
        };
        let id = request["id"].as_str().unwrap_or_default().to_owned();
        match request["op"].as_str().unwrap_or_default() {
            "write" => {
                let text = request["text"].as_str().unwrap_or_default();
                crate::clipboard::write(text, self.window.upgrade().as_ref());
                self.clip_reply(&id, true, "");
            }
            "write_image" => {
                use base64::Engine;
                let mime = request["mime"].as_str().unwrap_or_default().to_owned();
                let encoded = request["encoded"].as_str().unwrap_or_default();
                let ok = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()
                    .filter(|bytes| bytes.len() <= 32 * 1024 * 1024)
                    .is_some_and(|bytes| crate::clipboard::write_image(&bytes, &mime));
                self.clip_reply(&id, ok, "");
            }
            "read" => {
                let number = self.number;
                std::thread::spawn(move || {
                    let text = match crate::clipboard::read() {
                        Some(crate::clipboard::Clip::Text(text)) => text,
                        _ => String::new(),
                    };
                    let _ = slint::invoke_from_event_loop(move || {
                        let page =
                            PAGES.with_borrow(|all| all.get(&number).and_then(|w| w.upgrade()));
                        if let Some(page) = page {
                            page.clip_reply(&id, true, &text);
                        }
                    });
                });
            }
            _ => {}
        }
    }

    fn clip_reply(&self, id: &str, ok: bool, text: &str) {
        let id = serde_json::Value::from(id).to_string();
        let text = serde_json::Value::from(text).to_string();
        let script =
            format!("window.__breadwebClipReply && window.__breadwebClipReply({id}, {ok}, {text})");
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&script.as_str().into()), None, 0);
        }
    }

    fn run_script(&self, script: &str) {
        if let Some(frame) = self
            .browser()
            .and_then(|b| b.focused_frame().or_else(|| b.main_frame()))
        {
            frame.execute_java_script(Some(&script.into()), None, 0);
        }
    }

    fn insert(self: &std::rc::Rc<Self>, text: &str) {
        let number = self.number;
        let text = text.to_owned();
        // Chromium's own input path works in shadow roots and rich editors too.
        self.devtools_call(
            "Input.insertText",
            serde_json::json!({ "text": text }),
            move |reply| {
                if reply.is_ok() {
                    return;
                }
                let Some(page) =
                    PAGES.with_borrow(|all| all.get(&number).and_then(|w| w.upgrade()))
                else {
                    return;
                };
                let quoted = serde_json::Value::from(text).to_string();
                let script =
                    format!("window.__breadwebInsert && window.__breadwebInsert({quoted})");
                page.run_script(&script);
            },
        );
    }

    fn insert_image(&self, bytes: &[u8], mime: &str) {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let values = serde_json::json!([mime, encoded]).to_string();
        let script =
            format!("window.__breadwebPasteImage && window.__breadwebPasteImage(...{values})");
        self.run_script(&script);
    }

    /// Where the page really is, whatever it says about itself.
    pub fn address(&self) -> Option<String> {
        let frame = self.browser()?.main_frame()?;
        Some(CefString::from(&frame.url()).to_string())
    }

    /// Put a login into the page, if it is still on the same site. Frames from
    /// other sites are never given one.
    pub fn fill(&self, address: &str, user: &str, password: &str, code: &str, fresh: bool) {
        let frame = self.browser().and_then(|b| b.main_frame());
        let (Some(frame), Some(origin)) = (frame, origin(address)) else {
            return;
        };
        let text = |t: &str| serde_json::Value::from(t).to_string();
        let script = format!(
            "{}({}, {}, {}, {}, {fresh})",
            include_str!("fill.js").trim_end(),
            text(&origin),
            text(user),
            text(password),
            text(code)
        );
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }

    /// Apply or remove the optional SEQTA dark theme on the main document.
    pub fn seqta_dark(&self) {
        let Some(frame) = self.browser().and_then(|browser| browser.main_frame()) else {
            return;
        };
        let address = CefString::from(&frame.url()).to_string();
        if origin(&address).is_none() {
            return;
        }
        let on = SEQTA_DARK.get();
        let css = if on {
            include_str!("seqta-dark/theme.css")
        } else {
            ""
        };
        let css = serde_json::Value::from(css);
        let script = format!(
            "{}({on}, {css})",
            include_str!("seqta-dark/apply.js").trim(),
        );
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }

    /// Put a card or identity in the page, if it is still the same site.
    pub fn fill_item(&self, address: &str, kind: &str, parts: &serde_json::Value) {
        let frame = self.browser().and_then(|b| b.main_frame());
        let (Some(frame), Some(origin)) = (frame, origin(address)) else {
            return;
        };
        let text = |t: &str| serde_json::Value::from(t).to_string();
        let script = format!(
            "{}({}, {}, {parts})",
            include_str!("fill-item.js").trim_end(),
            text(&origin),
            text(kind),
        );
        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
    }

    pub fn choose(&self, choice: Choice) {
        let Some(browser) = self.browser() else {
            return;
        };
        let frame = browser.focused_frame().or_else(|| browser.main_frame());
        let (Some(frame), Some(host)) = (frame, browser.host()) else {
            return;
        };
        match choice {
            Choice::Save(url) => host.start_download(Some(&url.as_str().into())),
            Choice::SavePage => self.save_page(),
            Choice::Back => browser.go_back(),
            Choice::Forward => browser.go_forward(),
            Choice::Reload => browser.reload(),
            Choice::Undo => frame.undo(),
            Choice::Redo => frame.redo(),
            Choice::Cut => self.copy_selection(true),
            Choice::Copy => self.copy_selection(false),
            Choice::Paste => self.paste(),
            Choice::PastePlain => self.paste_plain(),
            Choice::SelectAll => frame.select_all(),
            Choice::Spell(word) => host.replace_misspelling(Some(&word.as_str().into())),
            Choice::Learn(word) => host.add_word_to_dictionary(Some(&word.as_str().into())),
            // The window does these.
            Choice::Open { .. } | Choice::CopyText(_) | Choice::Note { .. } | Choice::Passwords => {
            }
        }
    }

    pub fn leave_fullscreen(&self) {
        if let Some(host) = self.host() {
            host.exit_fullscreen(1);
        }
    }

    pub fn loading(&self) -> bool {
        self.loading.get()
    }

    /// How much has loaded, from 0 to 1.
    pub fn progress(&self) -> f32 {
        self.progress.get()
    }

    /// Whether it can go back, and forward.
    pub fn ways(&self) -> (bool, bool) {
        self.ways.get()
    }

    /// What is selected on the page, or nothing.
    pub fn selected(&self, done: impl FnOnce(String) + 'static) {
        self.read("String(getSelection())", done);
    }

    /// The words of a link to this address, or nothing.
    pub fn link_words(&self, url: &str, done: impl FnOnce(String) + 'static) {
        let url = serde_json::Value::from(url);
        let ask = format!("[...document.links].find(a => a.href === {url})?.innerText ?? ''");
        self.read(&ask, done);
    }

    /// What this script says, if it is text.
    fn read(&self, script: &str, done: impl FnOnce(String) + 'static) {
        let ask = serde_json::json!({ "expression": script });
        self.devtools_call("Runtime.evaluate", ask, move |reply| {
            let text = reply.ok();
            let text = text.and_then(|r| r["result"]["value"].as_str().map(str::to_owned));
            done(text.unwrap_or_default());
        });
    }

    /// Ask Chromium's debugging protocol something, and hear the answer.
    pub fn devtools_call(
        &self,
        method: &str,
        params: serde_json::Value,
        done: impl FnOnce(Result<serde_json::Value, String>) + 'static,
    ) {
        let Some(host) = self.host() else {
            done(Err("the page is gone".into()));
            return;
        };
        let id = self.devtools_next.replace(self.devtools_next.get() + 1);
        // CEF may answer while sending, so listen first.
        self.devtools_waiting
            .borrow_mut()
            .insert(id, Box::new(done));
        if !crate::passkeys::send(&host, id, method, params) {
            let waiting = self.devtools_waiting.borrow_mut().remove(&id);
            if let Some(done) = waiting {
                done(Err("the browser did not take the message".into()));
            }
            return;
        }
        let number = self.number;
        Timer::single_shot(std::time::Duration::from_secs(10), move || {
            let Some(page) =
                PAGES.with_borrow(|all| all.get(&number).and_then(|weak| weak.upgrade()))
            else {
                return;
            };
            let waiting = page.devtools_waiting.borrow_mut().remove(&id);
            if let Some(done) = waiting {
                done(Err("the browser did not answer".into()));
            }
        });
    }

    pub fn attach_devtools(&self, page: std::rc::Weak<Page>) {
        let Some(host) = self.host() else { return };
        let mut observer = crate::passkeys::Observer::new(page);
        *self.devtools.borrow_mut() = host.add_dev_tools_message_observer(Some(&mut observer));
        self.follow_look();
    }

    /// Tell the site whether to use its dark theme, if it has one.
    pub fn follow_look(&self) {
        let look = if DARK.get() { "dark" } else { "light" };
        self.devtools_call(
            "Emulation.setEmulatedMedia",
            serde_json::json!({
                "features": [{ "name": "prefers-color-scheme", "value": look }]
            }),
            |_| {},
        );
    }

    pub fn devtools_message(&self, bytes: &[u8]) {
        let Ok(message) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return;
        };
        if let Some(id) = message["id"].as_i64() {
            let waiting = self.devtools_waiting.borrow_mut().remove(&(id as i32));
            if let Some(done) = waiting {
                let outcome = match message.get("error") {
                    Some(error) => Err(error["message"]
                        .as_str()
                        .unwrap_or("the browser refused")
                        .to_owned()),
                    None => Ok(message["result"].clone()),
                };
                done(outcome);
            }
        } else if let Some(method) = message["method"].as_str()
            && method.starts_with("WebAuthn.")
        {
            self.tell(Event::Devtools {
                method: method.to_owned(),
                params: message["params"].clone(),
            });
        }
    }

    /// Tell the passkey helper in the page the user's choice.
    pub fn passkey_reply(&self, message: serde_json::Value) {
        let token = self.passkey_token.borrow().clone();
        if token.is_empty() {
            return;
        }
        let token = serde_json::Value::from(token).to_string();
        let message = message.to_string();
        let script =
            format!("window.__breadwebPasskey && window.__breadwebPasskey({token}, {message})");
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&script.as_str().into()), None, 0);
        }
    }

    pub fn set_passkey_token(&self, token: &str) {
        *self.passkey_token.borrow_mut() = token.to_owned();
    }

    fn host(&self) -> Option<BrowserHost> {
        self.browser.borrow().as_ref()?.host()
    }

    fn measure(&self) {
        if let Some(window) = self.window.upgrade() {
            self.size.set((
                (window.get_page_width() as i32).max(1),
                (window.get_page_height() as i32).max(1),
            ));
            let scale = window.window().scale_factor();
            self.scale.set(scale);
            let screen = window.window().with_winit_window(|w| {
                let size = w.current_monitor()?.size();
                let part = |n: u32| (n as f32 / scale).round() as i32;
                Some((part(size.width), part(size.height)))
            });
            self.screen.set(screen.flatten());
        }
    }

    pub fn resized(&self) {
        self.measure();
        if let Some(host) = self.host() {
            host.notify_screen_info_changed();
            host.was_resized();
        }
    }

    pub fn focused(&self, focused: bool) {
        if let Some(host) = self.host() {
            host.set_focus(focused.into());
        }
    }

    /// CEF fixes the drag data at enter. Advertise Files with an inert name,
    /// then replace that drag with the actual files only after a Wayland drop.
    pub fn file_over(&self, x: f32, y: f32, enter: bool) {
        if let Some(host) = self.host() {
            let event = self.mouse(x, y, 0);
            let copy = cef::sys::cef_drag_operations_mask_t::DRAG_OPERATION_COPY.into();
            if enter && let Some(mut data) = drag_data_create() {
                data.add_file(Some(&"/dev/null/file".into()), None);
                host.drag_target_drag_enter(Some(&mut data), Some(&event), copy);
            }
            host.drag_target_drag_over(Some(&event), copy);
        }
    }

    pub fn file_leave(&self) {
        if let Some(host) = self.host() {
            host.drag_target_drag_leave();
        }
    }

    pub fn file_drop(&self, x: f32, y: f32, paths: &[String]) {
        let (Some(host), Some(mut data)) = (self.host(), drag_data_create()) else {
            return;
        };
        for path in paths {
            data.add_file(Some(&path.as_str().into()), None);
        }
        if let Some(window) = self.window.upgrade() {
            window.invoke_focus_page();
        }
        let event = self.mouse(x, y, 0);
        let copy = cef::sys::cef_drag_operations_mask_t::DRAG_OPERATION_COPY.into();
        host.drag_target_drag_enter(Some(&mut data), Some(&event), copy);
        host.drag_target_drag_over(Some(&event), copy);
        host.drag_target_drop(Some(&event));
    }

    fn mouse(&self, x: f32, y: f32, modifiers: u32) -> MouseEvent {
        MouseEvent {
            x: x as i32,
            y: y as i32,
            modifiers: modifiers | self.buttons.get(),
        }
    }

    /// Send a drag over the page. Returns false if there is no drag.
    fn dragging(&self, x: f32, y: f32, modifiers: u32) -> bool {
        let Some(host) = self.host() else {
            return false;
        };
        let (mut data, ops, enter) = {
            let mut all = self.drag.borrow_mut();
            let Some(drag) = all.as_mut() else {
                return false;
            };
            let enter = !drag.entered;
            drag.entered = true;
            (Clone::clone(&drag.data), drag.ops, enter)
        };
        let event = self.mouse(x, y, modifiers);
        if enter {
            host.drag_target_drag_enter(Some(&mut data), Some(&event), ops);
        }
        host.drag_target_drag_over(Some(&event), ops);
        true
    }

    fn end_drag(&self, event: &MouseEvent) -> bool {
        let Some(drag) = self.drag.borrow_mut().take() else {
            return false;
        };
        let Some(host) = self.host() else {
            return true;
        };
        let mut data = drag.data;
        if !drag.entered {
            host.drag_target_drag_enter(Some(&mut data), Some(event), drag.ops);
        }
        host.drag_target_drop(Some(event));
        use cef::sys::cef_drag_operations_mask_t as Op;
        let allowed: Op = drag.ops.into();
        let op = if (allowed & Op::DRAG_OPERATION_MOVE) != Op::DRAG_OPERATION_NONE {
            Op::DRAG_OPERATION_MOVE
        } else if (allowed & Op::DRAG_OPERATION_COPY) != Op::DRAG_OPERATION_NONE {
            Op::DRAG_OPERATION_COPY
        } else {
            Op::DRAG_OPERATION_NONE
        };
        host.drag_source_ended_at(event.x, event.y, DragOperationsMask::from(op));
        host.drag_source_system_drag_ended();
        true
    }

    pub fn moved(&self, x: f32, y: f32, modifiers: u32) {
        if self.dragging(x, y, modifiers) {
            return;
        }
        if let Some(host) = self.host() {
            host.send_mouse_move_event(Some(&self.mouse(x, y, modifiers)), 0);
        }
        // CEF calls back into start_dragging during the move that begins a
        // drag, so tell the page where the pointer is before the next move.
        let _ = self.dragging(x, y, modifiers);
    }

    pub fn button(&self, button: MouseButtonType, down: bool, x: f32, y: f32, modifiers: u32) {
        let flag = match button {
            MouseButtonType::LEFT => keys::LEFT_BUTTON,
            MouseButtonType::MIDDLE => keys::MIDDLE_BUTTON,
            MouseButtonType::RIGHT => keys::RIGHT_BUTTON,
            _ => 0,
        };
        self.buttons.set(if down {
            self.buttons.get() | flag
        } else {
            self.buttons.get() & !flag
        });
        let event = self.mouse(x, y, modifiers);
        if down {
            let last = self.clicks.get();
            let again = last.at.is_some_and(|at| at.elapsed().as_millis() < 400)
                && (last.x - event.x).abs() < 5
                && (last.y - event.y).abs() < 5;
            self.clicks.set(Clicks {
                at: Some(std::time::Instant::now()),
                x: event.x,
                y: event.y,
                count: if again { last.count % 3 + 1 } else { 1 },
            });
        }
        if self.drag.borrow().is_some() {
            if button == MouseButtonType::LEFT && !down {
                self.end_drag(&event);
            }
            return;
        }
        if let Some(host) = self.host() {
            host.send_mouse_click_event(
                Some(&event),
                button,
                (!down).into(),
                self.clicks.get().count.max(1),
            );
        }
    }

    pub fn scrolled(&self, x: f32, y: f32, dx: f32, dy: f32, modifiers: u32) {
        if modifiers & keys::CONTROL != 0 {
            if dy != 0.0 {
                self.zoom(dy.signum() as i32);
            }
            return;
        }
        if let Some(host) = self.host() {
            host.send_mouse_wheel_event(
                Some(&self.mouse(x, y, modifiers)),
                dx.round() as i32,
                dy.round() as i32,
            );
        }
    }

    pub fn key(
        self: &std::rc::Rc<Self>,
        text: &str,
        modifiers: u32,
        down: bool,
        physical: Option<keys::Physical>,
    ) {
        if is_text_commit(text) {
            if down && modifiers & (keys::CONTROL | keys::ALT) == 0 {
                self.insert(text);
            }
            return;
        }
        let (Some(host), Some(key)) = (self.host(), keys::resolve(text, physical)) else {
            return;
        };
        let mut event = KeyEvent {
            type_: if down {
                KeyEventType::RAWKEYDOWN
            } else {
                KeyEventType::KEYUP
            },
            modifiers,
            windows_key_code: key.code,
            native_key_code: key.native,
            character: key.types,
            unmodified_character: key.types,
            ..Default::default()
        };
        host.send_key_event(Some(&event));
        if down && key.types != 0 && modifiers & (keys::CONTROL | keys::ALT) == 0 {
            event.type_ = KeyEventType::CHAR;
            event.windows_key_code = key.types.into();
            host.send_key_event(Some(&event));
        }
    }

    /// Close it, once its downloads are done.
    pub fn close(&self) {
        if self.saving.borrow().is_empty() {
            return self.close_now();
        }
        self.closing.set(true);
        drop(self.questions.take());
        self.set_muted(true);
        // The page itself is not needed for that.
        self.go("about:blank");
    }

    /// Chromium says nothing about downloads that end with their page.
    fn end_saving(&self) {
        for (path, save) in self.saving.take() {
            stop_saving(&path);
            self.tell(Event::Saving(Save {
                how: How::Failed,
                ..save
            }));
        }
    }

    /// Close it, and stop its downloads.
    pub fn close_now(&self) {
        self.closing.set(true);
        drop(self.questions.take());
        self.end_saving();
        if let Some(host) = self.host() {
            host.close_browser(1);
        }
    }
}

use page_client::PageClient;

#[allow(
    clippy::too_many_arguments,
    reason = "CEF generates one constructor argument per handler"
)]
mod page_client {
    use super::*;

    wrap_client! {
        pub(super) struct PageClient {
            page: std::rc::Rc<Page>,
            render: RenderHandler,
            display: DisplayHandler,
            life: LifeSpanHandler,
            load: LoadHandler,
            requests: RequestHandler,
            dialogs: JsdialogHandler,
            permissions: PermissionHandler,
            finds: FindHandler,
            menus: ContextMenuHandler,
            files: DialogHandler,
            saves: DownloadHandler,
        }

        impl Client {
            fn on_process_message_received(
                &self,
                _browser: Option<&mut Browser>,
                frame: Option<&mut Frame>,
                _source: ProcessId,
                message: Option<&mut ProcessMessage>,
            ) -> i32 {
                if let Some(video) = message.as_deref().and_then(fields::sponsor) {
                    if !self.page.private.get() && frame.is_some_and(|f| f.is_main() != 0) {
                        sponsor::start(self.page.number, video);
                    }
                    return 1;
                }
                if let Some((first, names)) = message.as_deref().and_then(fields::hide) {
                    let page = self.page.address().unwrap_or_default();
                    let css = adblock::hiding(&page, &names, first);
                    if let Some(frame) = frame.filter(|_| !css.is_empty()) {
                        let css = serde_json::Value::from(css);
                        let script = format!(
                            "(()=>{{const s=new CSSStyleSheet();s.replaceSync({css});\
                             document.adoptedStyleSheets=[...document.adoptedStyleSheets,s]}})()"
                        );
                        frame.execute_java_script(Some(&script.as_str().into()), None, 0);
                    }
                    return 1;
                }
                if let Some(on) = message.as_deref().and_then(fields::audio) {
                    self.page.tell(Event::Audio(on));
                    return 1;
                }
                if let Some(icons) = message.as_deref().and_then(fields::icons) {
                    if frame.is_some_and(|f| f.is_main() != 0) {
                        self.page.tell(Event::Icons(icons.urls));
                    }
                    return 1;
                }
                if let Some(passkey) = message.as_deref().and_then(fields::passkey) {
                    if frame.is_some_and(|f| f.is_main() != 0) {
                        self.page.tell(Event::Passkey(passkey));
                    }
                    return 1;
                }
                if let Some(clip) = message.as_deref().and_then(fields::clip) {
                    match clip.kind.as_str() {
                        // Only a selection that breadweb asked for goes to the clipboard.
                        "copy" | "cut" => {
                            if self.page.copying.replace(false) && !clip.text.is_empty() {
                                self.page.tell(Event::Copied(clip.text));
                            }
                        }
                        "api" => self.page.clipboard_api(&clip.text),
                        _ => {}
                    }
                    return 1;
                }
                if let Some(used) = message.as_deref().and_then(fields::used) {
                    if frame.is_some_and(|f| f.is_main() != 0) {
                        self.page.tell(Event::Used(used));
                    }
                    return 1;
                }
                let field = message.and_then(|m| fields::read(m, self.page.scale.get()));
                let Some(field) = field else { return 0 };
                self.page.tell(Event::Field(field));
                1
            }

            fn render_handler(&self) -> Option<RenderHandler> {
                Some(self.render.clone())
            }

            fn display_handler(&self) -> Option<DisplayHandler> {
                Some(self.display.clone())
            }

            fn life_span_handler(&self) -> Option<LifeSpanHandler> {
                Some(self.life.clone())
            }

            fn load_handler(&self) -> Option<LoadHandler> {
                Some(self.load.clone())
            }

            fn request_handler(&self) -> Option<RequestHandler> {
                Some(self.requests.clone())
            }

            fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
                Some(self.dialogs.clone())
            }

            fn permission_handler(&self) -> Option<PermissionHandler> {
                Some(self.permissions.clone())
            }

            fn find_handler(&self) -> Option<FindHandler> {
                Some(self.finds.clone())
            }

            fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
                Some(self.menus.clone())
            }

            fn dialog_handler(&self) -> Option<DialogHandler> {
                Some(self.files.clone())
            }

            fn download_handler(&self) -> Option<DownloadHandler> {
                Some(self.saves.clone())
            }
        }
    }
}

wrap_render_handler! {
    struct PageRender {
        page: std::rc::Rc<Page>,
    }

    impl RenderHandler {
        fn start_dragging(
            &self,
            _browser: Option<&mut Browser>,
            drag_data: Option<&mut DragData>,
            allowed_ops: DragOperationsMask,
            _x: i32,
            _y: i32,
        ) -> i32 {
            let Some(drag_data) = drag_data else { return 0 };
            drag_data.reset_file_contents();
            *self.page.drag.borrow_mut() = Some(Dragging {
                data: Clone::clone(drag_data),
                ops: allowed_ops,
                entered: false,
            });
            1
        }

        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                (rect.width, rect.height) = self.page.size.get();
            }
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> i32 {
            let Some(info) = info else { return 0 };
            info.device_scale_factor = self.page.scale.get();
            let (width, height) = self.page.size.get();
            // Dropdowns are kept inside this one.
            info.available_rect = Rect { x: 0, y: 0, width, height };
            // A shared screen is made no bigger than this one.
            let (w, h) = self.page.screen.get().unwrap_or((width, height));
            info.rect = Rect { x: 0, y: 0, width: w.max(width), height: h.max(height) };
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: i32) {
            if !self.page.shown.get() {
                return;
            }
            if let Some(window) = self.page.window.upgrade() {
                window.set_popup_open(show != 0);
                if show == 0 {
                    self.page.popup_frames.clear();
                    window.set_popup(Default::default());
                }
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let (Some(window), Some(rect)) = (self.page.window.upgrade(), rect) {
                window.set_popup_x(rect.x as f32);
                window.set_popup_y(rect.y as f32);
                window.set_popup_width(rect.width as f32);
                window.set_popup_height(rect.height as f32);
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            _kind: PaintElementType,
            _dirty: Option<&[Rect]>,
            _buffer: *const u8,
            _width: i32,
            _height: i32,
        ) {
            eprintln!("breadweb: CEF drew a frame on the CPU, which is not shown");
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            kind: PaintElementType,
            _dirty: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            let (Some(window), Some(info)) = (self.page.window.upgrade(), info) else {
                return;
            };
            let frames = if kind == PaintElementType::POPUP {
                &self.page.popup_frames
            } else {
                &self.page.frames
            };
            // SAFETY: this is the callback that the frame belongs to.
            match unsafe { self.page.gpu.picture(frames, info) } {
                Ok(picture) if kind == PaintElementType::POPUP => {
                    if self.page.shown.get() {
                        window.set_popup(picture);
                    }
                }
                Ok(picture) => {
                    *self.page.picture.borrow_mut() = picture.clone();
                    if self.page.shown.get() {
                        let first = window.get_page().size().width == 0;
                        window.set_page(picture);
                        if first {
                            window.set_old_page(Default::default());
                            window.invoke_turn_page(0.0, 0.0);
                        }
                        FRAMES.set(FRAMES.get() + 1);
                        // The compositor asks for no drawing while the window
                        // is out of sight. This frame is still to be drawn, so
                        // the window will be as soon as it is seen again.
                        let since = WAITING.get().unwrap_or_else(std::time::Instant::now);
                        WAITING.set(Some(since));
                        if since.elapsed() > UNSEEN {
                            let page = self.page.clone();
                            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                                if WAITING.get().is_some() {
                                    page.pause();
                                }
                            });
                        }
                    }
                }
                Err(error) => eprintln!("breadweb: could not show a frame: {error}"),
            }
        }
    }
}

wrap_display_handler! {
    struct PageDisplay {
        page: std::rc::Rc<Page>,
    }

    impl DisplayHandler {
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.page.tell(Event::Title(title.to_string()));
            }
        }

        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if let (Some(frame), Some(url)) = (frame, url)
                && frame.is_main() == 1
            {
                // These were for the page before.
                self.page.withdraw(|k| k == Kind::Media);
                self.page.tell(Event::Address(url.to_string()));
            }
        }

        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, on: i32) {
            self.page.tell(Event::Fullscreen(on != 0));
        }

        fn on_loading_progress_change(&self, _browser: Option<&mut Browser>, progress: f64) {
            self.page.progress.set((progress as f32).clamp(0.1, 1.0));
            self.page.tell(Event::Loading);
        }

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: std::os::raw::c_ulong,
            kind: CursorType,
            _custom: Option<&CursorInfo>,
        ) -> i32 {
            self.page.cursor.set(match kind {
                CursorType::HAND => 1,
                CursorType::IBEAM => 2,
                CursorType::CROSS => 3,
                CursorType::WAIT => 4,
                CursorType::NOTALLOWED => 5,
                CursorType::MOVE => 6,
                CursorType::GRAB => 7,
                CursorType::GRABBING => 8,
                CursorType::COLUMNRESIZE | CursorType::EASTWESTRESIZE => 9,
                CursorType::ROWRESIZE | CursorType::NORTHSOUTHRESIZE => 10,
                CursorType::NONE => 11,
                _ => 0,
            });
            if let Some(window) = self.page.window.upgrade()
                && self.page.shown.get()
            {
                window.set_page_cursor(self.page.cursor.get());
            }
            1
        }
    }
}

wrap_load_handler! {
    struct PageLoad {
        page: std::rc::Rc<Page>,
    }

    impl LoadHandler {
        fn on_load_start(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, _transition: TransitionType) {
            if frame.is_some_and(|frame| frame.is_main() != 0) {
                self.page.file_epoch.set(self.page.file_epoch.get() + 1);
            }
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: i32,
        ) {
            if SEQTA_DARK.get() && frame.is_some_and(|frame| frame.is_main() != 0) {
                self.page.seqta_dark();
            }
        }

        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            loading: i32,
            back: i32,
            forward: i32,
        ) {
            if loading != 0 && !self.page.loading.replace(loading != 0) {
                self.page.progress.set(0.1);
            }
            self.page.loading.set(loading != 0);
            self.page.ways.set((back != 0, forward != 0));
            self.page.tell(Event::Loading);
        }
    }
}

/// Open a link in a tab of its own.
fn in_a_tab(page: &Page, url: Option<&CefString>, how: WindowOpenDisposition) {
    if let Some(url) = url.map(|u| u.to_string()).filter(|u| !u.is_empty()) {
        page.tell(Event::Open {
            url,
            show: how != WindowOpenDisposition::NEW_BACKGROUND_TAB,
        });
    }
}

wrap_resource_request_handler! {
    struct PageResource {
        source: String,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else {
                return ReturnValue::CONTINUE;
            };
            let mut url = CefString::from(&request.url()).to_string();
            let main = frame.as_ref().is_some_and(|f| f.is_main() != 0);
            if main
                && crate::settings::https_only()
                && url.starts_with("http://")
                && !url.starts_with("http://localhost")
                && !url.starts_with("http://127.0.0.1")
            {
                let upgraded = format!("https://{}", &url["http://".len()..]);
                let cef_url = CefString::from(upgraded.as_str());
                request.set_url(Some(&cef_url));
                url = upgraded;
            }
            let method = CefString::from(&request.method()).to_string();
            if adblock::dnt() {
                let name = CefString::from("DNT");
                let value = CefString::from("1");
                request.set_header_by_name(Some(&name), Some(&value), 1);
            }
            let kind = adblock::kind(request.resource_type());
            let source = if self.source.is_empty() {
                CefString::from(&request.first_party_for_cookies()).to_string()
            } else {
                self.source.clone()
            };
            // A page on its way in is not the one in the tab yet.
            let page = if kind == "document" {
                url.clone()
            } else {
                let top = browser.and_then(|b| b.main_frame());
                top.map(|f| CefString::from(&f.url()).to_string()).unwrap_or_default()
            };
            if adblock::should_block(&page, &url, &source, &method, kind) {
                if let Some(callback) = callback {
                    callback.cancel();
                }
                return ReturnValue::CANCEL;
            }
            ReturnValue::CONTINUE
        }
    }
}

wrap_request_handler! {
    struct PageRequests {
        page: std::rc::Rc<Page>,
        number: u64,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _is_navigation: i32,
            _is_download: i32,
            request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            let source = request_initiator
                .map(|s| s.to_string())
                .or_else(|| {
                    request
                        .as_ref()
                        .map(|r| CefString::from(&r.first_party_for_cookies()).to_string())
                })
                .unwrap_or_default();
            Some(PageResource::new(source))
        }

        // Called on another thread, where the page must not be touched.
        fn auth_credentials(
            &self,
            _browser: Option<&mut Browser>,
            _origin: Option<&CefString>,
            proxy: i32,
            host: Option<&CefString>,
            port: i32,
            _realm: Option<&CefString>,
            _scheme: Option<&CefString>,
            callback: Option<&mut AuthCallback>,
        ) -> i32 {
            let (Some(callback), Some(host)) = (callback.cloned(), host) else {
                return 0;
            };
            let what = if proxy != 0 { "The proxy " } else { "" };
            let host = match port {
                80 | 443 => host.to_string(),
                port => format!("{host}:{port}"),
            };
            let title = format!("{what}{host} asks you to log in");
            let number = self.number;
            slint::invoke_from_event_loop(move || {
                let page = PAGES.with_borrow(|all| all.get(&number)?.upgrade());
                let Some(page) = page else {
                    return callback.cancel();
                };
                let mut question = Question::new(
                    Kind::Login,
                    title,
                    "",
                    "Log in",
                    "Cancel",
                    move |typed| match typed {
                        Some(t) => callback.cont(
                            Some(&t.first.as_str().into()),
                            Some(&t.second.as_str().into()),
                        ),
                        None => callback.cancel(),
                    },
                );
                question.first = Some("Name");
                question.password = true;
                page.ask(question);
            })
            .is_ok()
            .into()
        }

        fn on_certificate_error(
            &self,
            _browser: Option<&mut Browser>,
            error: Errorcode,
            url: Option<&CefString>,
            _info: Option<&mut Sslinfo>,
            callback: Option<&mut Callback>,
        ) -> i32 {
            let (Some(callback), Some(url)) = (callback.cloned(), url) else {
                return 0;
            };
            let text = format!(
                "Someone may be pretending to be this site, and could read what you \
                 send, such as passwords.\n\nIts certificate is not valid ({}).",
                format!("{:?}", error.as_ref()).trim_start_matches("ERR_")
            );
            self.page.ask(Question::new(
                Kind::Certificate,
                format!("{} is not safe", site(&url.to_string())),
                &text,
                "Open it anyway",
                "Stay away",
                move |typed| match typed {
                    Some(_) => callback.cont(),
                    None => callback.cancel(),
                },
            ));
            1
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            status: TerminationStatus,
            _code: i32,
            _text: Option<&CefString>,
        ) {
            let text = if status == TerminationStatus::PROCESS_OOM {
                "It ran out of memory."
            } else {
                "Anything you had typed in it is lost."
            };
            self.page.withdraw(|_| true);
            let page = std::rc::Rc::downgrade(&self.page);
            self.page.ask(Question::new(
                Kind::Crash,
                "This page crashed".into(),
                text,
                "Reload",
                "Not now",
                move |typed| {
                    if let (Some(_), Some(page)) = (typed, page.upgrade()) {
                        page.reload();
                    }
                },
            ));
        }

        // A link that was clicked with Ctrl or the middle button.
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            url: Option<&CefString>,
            how: WindowOpenDisposition,
            user: i32,
        ) -> i32 {
            if user != 0 {
                in_a_tab(&self.page, url, how);
            }
            1
        }
    }
}

/// The scheme, host and port of an address, as pages see them.
pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    (!host.is_empty()).then(|| format!("{scheme}://{host}"))
}

/// The part of an address that says whose page it is.
fn site(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    if host.is_empty() { "This page" } else { host }
}

wrap_jsdialog_handler! {
    struct PageDialogs {
        page: std::rc::Rc<Page>,
    }

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin: Option<&CefString>,
            kind: JsdialogType,
            text: Option<&CefString>,
            default: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress: Option<&mut i32>,
        ) -> i32 {
            let Some(callback) = callback.cloned() else { return 0 };
            let origin = origin.map(|o| o.to_string()).unwrap_or_default();
            let text = text.map(|t| t.to_string()).unwrap_or_default();
            let no = if kind == JsdialogType::ALERT { "" } else { "Cancel" };
            let mut question = Question::new(
                Kind::Script,
                format!("{} says", site(&origin)),
                &text,
                "OK",
                no,
                move |typed| {
                    let text = typed.as_ref().map(|t| t.first.as_str().into());
                    callback.cont(typed.is_some().into(), text.as_ref());
                },
            );
            if kind == JsdialogType::PROMPT {
                question.first = Some("Answer");
                question.default = default.map(|d| d.to_string()).unwrap_or_default();
            }
            self.page.ask(question);
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _text: Option<&CefString>,
            reload: i32,
            callback: Option<&mut JsdialogCallback>,
        ) -> i32 {
            let Some(callback) = callback.cloned() else { return 0 };
            if self.page.closing.get() {
                callback.cont(1, None);
                return 1;
            }
            let page = std::rc::Rc::downgrade(&self.page);
            self.page.ask(Question::new(
                Kind::Script,
                "Leave this page?".into(),
                "What you changed on it may not be saved.",
                if reload != 0 { "Reload" } else { "Leave" },
                "Stay",
                move |typed| {
                    let stayed = typed
                        .is_none()
                        .then(|| page.upgrade())
                        .flatten()
                        .filter(|page| page.leaving.replace(false) && !page.closing.get());
                    callback.cont(typed.is_some().into(), None);
                    if let Some(page) = stayed {
                        page.tell(Event::Stayed);
                    }
                },
            ));
            1
        }

        fn on_reset_dialog_state(&self, _browser: Option<&mut Browser>) {
            self.page.withdraw(|k| k == Kind::Script);
        }
    }
}

fn menu(page: &Page, params: &ContextMenuParams) -> Vec<Line> {
    let text = |t: CefStringUserfree| CefString::from(&t).to_string();
    let mut lines: Vec<Line> = Vec::new();
    let mut apart = false;
    let mut add = |label: &str, choice: Choice, enabled: bool, new: bool| {
        apart |= new;
        let first = lines.is_empty();
        lines.push(Line {
            label: label.into(),
            choice,
            enabled,
            apart: std::mem::take(&mut apart) && !first,
        });
    };

    let word = text(params.misspelled_word());
    if !word.is_empty() {
        let mut list = CefStringList::new();
        params.dictionary_suggestions(Some(&mut list));
        for better in list.into_iter().take(4) {
            add(&better, Choice::Spell(better.clone()), true, false);
        }
        add("Add to dictionary", Choice::Learn(word), true, false);
    }
    let link = text(params.link_url());
    if !link.is_empty() {
        let open = |show| Choice::Open {
            url: link.clone(),
            show,
        };
        add("Open link in new tab", open(true), true, true);
        add("Open link behind this tab", open(false), true, false);
        add("Copy link", Choice::CopyText(link.clone()), true, false);
        add("Save link", Choice::Save(link.clone()), true, false);
        let note = Choice::Note {
            text: String::new(),
            link: true,
            url: link,
        };
        add("Save link as a note", note, true, false);
    }
    let source = text(params.source_url());
    if !source.is_empty() {
        let what = match params.media_type() {
            ContextMenuMediaType::IMAGE => "picture",
            ContextMenuMediaType::VIDEO => "video",
            ContextMenuMediaType::AUDIO => "sound",
            _ => "file",
        };
        let open = Choice::Open {
            url: source.clone(),
            show: true,
        };
        add(&format!("Open {what} in new tab"), open, true, true);
        add(
            &format!("Save {what}"),
            Choice::Save(source.clone()),
            true,
            false,
        );
        add(
            &format!("Copy {what} address"),
            Choice::CopyText(source),
            true,
            false,
        );
    }
    let selected = text(params.selection_text());
    let selected = selected.trim();
    if params.is_editable() != 0 {
        // The bits of cef_context_menu_edit_state_flags_t.
        let can = params.edit_state_flags().as_ref().0;
        let can = |bit: u32| can & (1 << bit) != 0;
        add("Fill a login", Choice::Passwords, true, true);
        add("Undo", Choice::Undo, can(0), true);
        add("Redo", Choice::Redo, can(1), false);
        add("Cut", Choice::Cut, can(2), true);
        add("Copy", Choice::Copy, can(3), false);
        add("Paste", Choice::Paste, can(4), false);
        add(
            "Paste as plain text",
            Choice::PastePlain,
            can(4) && crate::clipboard::has_text(),
            false,
        );
        add("Select all", Choice::SelectAll, can(6), false);
    } else if !selected.is_empty() {
        add("Copy", Choice::Copy, true, true);
    }
    if !selected.is_empty() {
        let short: String = selected.chars().take(20).collect();
        let more = if short.len() < selected.len() {
            "…"
        } else {
            ""
        };
        if let Some((url, _)) = crate::words::target(&selected.replace('\n', " ")) {
            let open = Choice::Open { url, show: true };
            add(&format!("Search for “{short}{more}”"), open, true, false);
        }
        if params.is_editable() == 0 {
            let note = Choice::Note {
                text: selected.into(),
                link: false,
                url: text(params.page_url()),
            };
            add("Save as a note", note, true, false);
        }
    }
    if lines.is_empty() {
        let (back, forward) = page.ways();
        let url = text(params.page_url());
        let mut add = |label: &str, choice, enabled, apart| {
            lines.push(Line {
                label: label.into(),
                choice,
                enabled,
                apart,
            });
        };
        add("Back", Choice::Back, back, false);
        add("Forward", Choice::Forward, forward, false);
        add("Reload", Choice::Reload, true, false);
        add("Copy address", Choice::CopyText(url.clone()), true, true);
        add("Save page as archive", Choice::SavePage, true, false);
        let note = Choice::Note {
            text: String::new(),
            link: false,
            url,
        };
        add("Save page as a note", note, true, false);
        add("Select all", Choice::SelectAll, true, false);
    }
    lines
}

wrap_context_menu_handler! {
    struct PageMenus {
        page: std::rc::Rc<Page>,
    }

    impl ContextMenuHandler {
        fn run_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            _model: Option<&mut MenuModel>,
            callback: Option<&mut RunContextMenuCallback>,
        ) -> i32 {
            let (Some(params), Some(callback)) = (params, callback) else {
                return 0;
            };
            self.page.tell(Event::Menu {
                x: params.xcoord(),
                y: params.ycoord(),
                lines: menu(&self.page, params),
            });
            // The window has its own menu, and nothing for CEF to do.
            callback.cancel();
            1
        }
    }
}

wrap_dialog_handler! {
    struct PageFiles;

    impl DialogHandler {
        fn on_file_dialog(
            &self,
            _browser: Option<&mut Browser>,
            mode: FileDialogMode,
            title: Option<&CefString>,
            default: Option<&CefString>,
            kinds: Option<&mut CefStringList>,
            _endings: Option<&mut CefStringList>,
            _names: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> i32 {
            let Some(callback) = callback.cloned() else { return 0 };
            let default = default.map(|d| d.to_string()).unwrap_or_default();
            let ask = Ask {
                want: match mode {
                    FileDialogMode::OPEN_MULTIPLE => Want::Several,
                    FileDialogMode::OPEN_FOLDER => Want::Folder,
                    FileDialogMode::SAVE => Want::Save,
                    _ => Want::One,
                },
                title: title.map(|t| t.to_string()).unwrap_or_default(),
                name: default.rsplit('/').next().unwrap_or_default().into(),
                kinds: kinds.map(|k| k.clone().into_iter().collect()).unwrap_or_default(),
            };
            files::ask(ask, move |chosen| {
                let mut list = CefStringList::new();
                for path in chosen.iter().filter_map(|p| p.to_str()) {
                    list.append(path);
                }
                if chosen.is_empty() {
                    callback.cancel();
                } else {
                    callback.cont(Some(&mut list));
                }
            });
            1
        }
    }
}

wrap_download_handler! {
    struct PageSaves {
        page: std::rc::Rc<Page>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _method: Option<&CefString>,
        ) -> i32 {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            _item: Option<&mut DownloadItem>,
            name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            let Some(callback) = callback else { return 0 };
            let folder = saves::folder();
            if let Err(error) = std::fs::create_dir_all(&folder) {
                eprintln!("breadweb: {}: {error}", folder.display());
                return 0;
            }
            let name = name.map(|n| n.to_string()).unwrap_or_default();
            let path = saves::place(&folder, &name, |p| {
                p.exists()
                    || SAVING.with_borrow(|all| all.contains_key(p))
                    || RESERVED.with_borrow(|all| all.contains(p))
            });
            RESERVED.with_borrow_mut(|all| {
                all.insert(path.clone());
            });
            callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let (Some(item), Some(callback)) = (item, callback) else {
                return;
            };
            let path = CefString::from(&item.full_path()).to_string();
            // It has none until its place is chosen.
            if path.is_empty() {
                return;
            }
            let path = std::path::PathBuf::from(path);
            RESERVED.with_borrow_mut(|all| {
                all.remove(&path);
            });
            let how = if item.is_complete() != 0 {
                How::Done
            } else if item.is_canceled() != 0 || item.is_interrupted() != 0 {
                How::Failed
            } else {
                How::Running
            };
            SAVING.with_borrow_mut(|all| match how {
                How::Running => all.insert(path.clone(), callback.clone()),
                _ => all.remove(&path),
            });
            let url = CefString::from(&item.url()).to_string();
            let save = Save {
                path: path.clone(),
                url,
                received: item.received_bytes(),
                total: item.total_bytes(),
                how,
                paused: item.is_paused() != 0,
            };
            let last = {
                let mut saving = self.page.saving.borrow_mut();
                match how {
                    How::Running => saving.insert(path, save.clone()),
                    _ => saving.remove(&path),
                };
                saving.is_empty()
            };
            self.page.tell(Event::Saving(save));
            if last && self.page.closing.get() {
                let page = std::rc::Rc::downgrade(&self.page);
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(page) = page.upgrade() {
                        page.close_now();
                    }
                });
            }
        }
    }
}

wrap_find_handler! {
    struct PageFinds {
        page: std::rc::Rc<Page>,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _id: i32,
            count: i32,
            _place: Option<&Rect>,
            which: i32,
            _last: i32,
        ) {
            self.page.tell(Event::Found(which, count));
        }
    }
}

wrap_permission_handler! {
    struct PagePermissions {
        page: std::rc::Rc<Page>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            origin: Option<&CefString>,
            wanted: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> i32 {
            let (Some(callback), Some(origin)) = (callback.cloned(), origin) else {
                return 0;
            };
            // Chromium cannot record the computer's sound here, and asking it to
            // would fail the picture too.
            let wanted = wanted & !question::COMPUTER_SOUND;
            if wanted == 0 {
                return 0;
            }
            let origin = origin.to_string();
            let kind = format!("media:{wanted}");
            let private = self.page.private.get();
            if !private && let Some(allow) = crate::permissions::decision(&origin, &kind) {
                if allow {
                    callback.cont(wanted);
                } else {
                    callback.cancel();
                }
                return 1;
            }
            let saved_origin = origin.clone();
            self.page.ask(Question::new(
                Kind::Media,
                format!("{} wants to", site(&origin)),
                &question::media(wanted),
                "Allow",
                "Block",
                move |typed| {
                    let allow = typed.is_some();
                    // Escape also says no, so only a yes is kept.
                    if allow {
                        if !private {
                            crate::permissions::remember(&saved_origin, &kind, true);
                        }
                        callback.cont(wanted);
                    } else {
                        callback.cancel();
                    }
                },
            ));
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            id: u64,
            origin: Option<&CefString>,
            wanted: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> i32 {
            let (Some(callback), Some(origin)) = (callback.cloned(), origin) else {
                return 0;
            };
            let origin = origin.to_string();
            let kind = format!("prompt:{wanted}");
            let private = self.page.private.get();
            if !private && let Some(allow) = crate::permissions::decision(&origin, &kind) {
                callback.cont(if allow {
                    PermissionRequestResult::ACCEPT
                } else {
                    PermissionRequestResult::DENY
                });
                return 1;
            }
            let saved_origin = origin.clone();
            self.page.ask(Question::new(
                Kind::Permission(id),
                format!("{} wants to", site(&origin)),
                &question::permission(wanted),
                "Allow",
                "Block",
                move |typed| {
                    let allow = typed.is_some();
                    if allow && !private {
                        crate::permissions::remember(&saved_origin, &kind, true);
                    }
                    callback.cont(if allow {
                        PermissionRequestResult::ACCEPT
                    } else {
                        PermissionRequestResult::DENY
                    });
                },
            ));
            1
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            id: u64,
            _result: PermissionRequestResult,
        ) {
            self.page.withdraw(|k| k == Kind::Permission(id));
        }
    }
}

wrap_life_span_handler! {
    struct PageLife {
        page: std::rc::Rc<Page>,
    }

    impl LifeSpanHandler {
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: i32,
            _url: Option<&CefString>,
            _name: Option<&CefString>,
            how: WindowOpenDisposition,
            user: i32,
            _features: Option<&PopupFeatures>,
            info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            extra: Option<&mut Option<DictionaryValue>>,
            _no_javascript: Option<&mut i32>,
        ) -> i32 {
            // Windows that nobody asked for are not opened.
            let (Some(info), Some(client)) = (info, client) else {
                return 1;
            };
            if user == 0 {
                return 1;
            }
            let popup = Page::new(self.page.window.clone(), self.page.gpu.clone(), true);
            popup.set_private(self.page.private.get());
            info.windowless_rendering_enabled = 1;
            info.shared_texture_enabled = 1;
            *client = Some(Page::client(&popup));
            if let Some(extra) = extra {
                *extra = fields::told();
            }
            self.page.tell(Event::Popup {
                page: popup,
                show: how != WindowOpenDisposition::NEW_BACKGROUND_TAB,
            });
            0
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            *self.page.browser.borrow_mut() = browser.cloned();
            self.page.attach_devtools(std::rc::Rc::downgrade(&self.page));
            if self.page.popup {
                OPEN.set(OPEN.get() + 1);
            }
            if self.page.closing.get() {
                self.page.close();
            } else if self.page.shown.get() {
                self.page.show();
            } else {
                self.page.hide();
            }
        }

        /// The page agreed to go. Its downloads would end with it, so then
        /// only its tab does. Nothing private goes on out of sight.
        fn do_close(&self, _browser: Option<&mut Browser>) -> i32 {
            if self.page.private.get() || self.page.saving.borrow().is_empty() {
                return 0;
            }
            if !self.page.closing.get() {
                self.page.tell(Event::Closed);
            }
            1
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.page.end_saving();
            let gone = self.page.browser.borrow_mut().take();
            drop(gone);
            OPEN.set(OPEN.get().saturating_sub(1));
            if !self.page.closing.get() {
                self.page.tell(Event::Closed);
            }
        }
    }
}

fn is_text_commit(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| chars.next().is_some() || first.len_utf16() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_and_multi_character_text_use_the_text_path() {
        assert!(is_text_commit("😀"));
        assert!(is_text_commit("e\u{301}"));
        assert!(!is_text_commit("w"));
        assert!(!is_text_commit("é"));
        assert!(!is_text_commit(""));
    }

    #[test]
    fn origins_are_what_pages_see() {
        let is = |url: &str, wanted: &str| assert_eq!(origin(url).as_deref(), Some(wanted));
        is("https://a.com/b?c#d", "https://a.com");
        is("http://localhost:8080/", "http://localhost:8080");
        is("https://a.com@evil.net/", "https://evil.net");
        assert_eq!(origin("file:///a"), None);
        assert_eq!(origin("about:blank"), None);
    }
}
