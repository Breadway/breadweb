//! One page: CEF draws it, and what the user does is sent to it.

use std::cell::{Cell, RefCell};

use cef::{rc::Rc, *};

use slint::ComponentHandle;

use crate::{MainWindow, gpu::Gpu, keys};

pub struct Page {
    window: slint::Weak<MainWindow>,
    gpu: Gpu,
    browser: RefCell<Option<Browser>>,
    size: Cell<(i32, i32)>,
    scale: Cell<f32>,
    /// The mouse buttons that are held.
    buttons: Cell<u32>,
    clicks: Cell<Clicks>,
    pub frames: Cell<u64>,
}

#[derive(Clone, Copy, Default)]
struct Clicks {
    at: Option<std::time::Instant>,
    x: i32,
    y: i32,
    count: i32,
}

impl Page {
    pub fn open(window: slint::Weak<MainWindow>, gpu: Gpu, url: &str) -> std::rc::Rc<Self> {
        let page = std::rc::Rc::new(Self {
            window,
            gpu,
            browser: RefCell::default(),
            size: Cell::new((1280, 800)),
            scale: Cell::new(1.0),
            buttons: Cell::default(),
            clicks: Cell::default(),
            frames: Cell::default(),
        });
        page.measure();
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
        let mut client = PageClient::new(
            PageRender::new(page.clone()),
            PageDisplay::new(page.clone()),
            PageLife::new(page.clone()),
        );
        browser_host_create_browser(
            Some(&info),
            Some(&mut client),
            Some(&url.into()),
            Some(&settings),
            None,
            None,
        );
        page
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
            self.scale.set(window.window().scale_factor());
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

    fn mouse(&self, x: f32, y: f32, modifiers: u32) -> MouseEvent {
        MouseEvent {
            x: x as i32,
            y: y as i32,
            modifiers: modifiers | self.buttons.get(),
        }
    }

    pub fn moved(&self, x: f32, y: f32, modifiers: u32) {
        if let Some(host) = self.host() {
            host.send_mouse_move_event(Some(&self.mouse(x, y, modifiers)), 0);
        }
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
        if let Some(host) = self.host() {
            host.send_mouse_wheel_event(
                Some(&self.mouse(x, y, modifiers)),
                dx.round() as i32,
                dy.round() as i32,
            );
        }
    }

    pub fn key(&self, text: &str, modifiers: u32, down: bool) {
        let (Some(host), Some(key)) = (self.host(), keys::pressed(text)) else {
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

    /// Ask the page to go. True once it has.
    pub fn close(&self) -> bool {
        match self.host() {
            Some(host) => {
                host.close_browser(1);
                false
            }
            None => true,
        }
    }

    pub fn closed(&self) -> bool {
        self.browser.borrow().is_none()
    }
}

wrap_client! {
    struct PageClient {
        render: RenderHandler,
        display: DisplayHandler,
        life: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life.clone())
        }
    }
}

wrap_render_handler! {
    struct PageRender {
        page: std::rc::Rc<Page>,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                (rect.width, rect.height) = self.page.size.get();
            }
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> i32 {
            let Some(info) = info else { return 0 };
            info.device_scale_factor = self.page.scale.get();
            1
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: i32) {
            if let Some(window) = self.page.window.upgrade() {
                window.set_popup_open(show != 0);
                if show == 0 {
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
            // SAFETY: this is the callback that the frame belongs to.
            match unsafe { self.page.gpu.picture(info) } {
                Ok(picture) if kind == PaintElementType::POPUP => window.set_popup(picture),
                Ok(picture) => {
                    window.set_page(picture);
                    self.page.frames.set(self.page.frames.get() + 1);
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
            if let (Some(window), Some(title)) = (self.page.window.upgrade(), title) {
                window.set_page_title(title.to_string().into());
            }
        }
    }
}

wrap_life_span_handler! {
    struct PageLife {
        page: std::rc::Rc<Page>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            *self.page.browser.borrow_mut() = browser.cloned();
            self.page.resized();
            self.page.focused(true);
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.page.browser.borrow_mut().take();
        }
    }
}
