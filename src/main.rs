mod gpu;
mod keys;
mod web;

use std::{
    cell::{Cell, OnceCell},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use cef::{args::Args, rc::Rc, *};
use slint::{
    ComponentHandle, Timer, TimerMode,
    language::{KeyboardModifiers, PointerEventButton, PointerEventKind},
    wgpu_30::{WGPUConfiguration, WGPUSettings, wgpu},
};

use web::Page;

mod ui {
    slint::include_modules!();
}
pub use ui::MainWindow;

/// CEF may have work that it does not ask for, so it is never left for longer.
const LONGEST_WAIT: Duration = Duration::from_millis(33);

thread_local! {
    static PUMP: Timer = Timer::default();
    static PUMPING: Cell<bool> = const { Cell::new(false) };
}

fn pump_in(delay: Duration) {
    PUMP.with(|timer| timer.start(TimerMode::SingleShot, delay.min(LONGEST_WAIT), pump));
}

fn pump() {
    pump_in(LONGEST_WAIT);
    if !PUMPING.replace(true) {
        do_message_loop_work();
        PUMPING.set(false);
    }
}

wrap_app! {
    struct Engine;

    impl App {
        fn on_before_command_line_processing(
            &self,
            process: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            // Only the main process, which has no name.
            if process.is_some_and(|p| !p.to_string().is_empty()) {
                return;
            }
            if let Some(line) = command_line {
                line.append_switch(Some(&"no-startup-window".into()));
                if line.has_switch(Some(&"ozone-platform".into())) == 0 {
                    line.append_switch_with_value(
                        Some(&"ozone-platform".into()),
                        Some(&"wayland".into()),
                    );
                }
                // Until logins are kept for real, do not touch the keyring.
                line.append_switch_with_value(
                    Some(&"password-store".into()),
                    Some(&"basic".into()),
                );
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(EngineProcess::new())
        }
    }
}

wrap_browser_process_handler! {
    struct EngineProcess;

    impl BrowserProcessHandler {
        // Called from any thread.
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let delay = Duration::from_millis(delay_ms.max(0) as u64);
            let _ = slint::invoke_from_event_loop(move || pump_in(delay));
        }
    }
}

fn profile() -> anyhow::Result<PathBuf> {
    if let Some(folder) = std::env::var_os("BREADWEB_PROFILE") {
        return Ok(std::path::absolute(folder)?);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
        .context("HOME is not set")?;
    Ok(data.join("breadweb"))
}

fn flags(modifiers: &KeyboardModifiers) -> u32 {
    [
        (modifiers.shift, keys::SHIFT),
        (modifiers.control, keys::CONTROL),
        (modifiers.alt, keys::ALT),
    ]
    .iter()
    .filter(|(held, _)| *held)
    .fold(0, |all, (_, flag)| all | flag)
}

fn connect(window: &MainWindow, page: &std::rc::Rc<OnceCell<std::rc::Rc<Page>>>) {
    let p = page.clone();
    window.on_page_resized(move || {
        if let Some(page) = p.get() {
            page.resized();
        }
    });
    let p = page.clone();
    window.on_page_focused(move |focused| {
        if let Some(page) = p.get() {
            page.focused(focused);
        }
    });
    let p = page.clone();
    window.on_pointer(move |kind, button, x, y, modifiers| {
        let Some(page) = p.get() else { return };
        let modifiers = flags(&modifiers);
        let down = match kind {
            PointerEventKind::Move => return page.moved(x, y, modifiers),
            PointerEventKind::Down => true,
            _ => false,
        };
        let button = match button {
            PointerEventButton::Left => MouseButtonType::LEFT,
            PointerEventButton::Middle => MouseButtonType::MIDDLE,
            PointerEventButton::Right => MouseButtonType::RIGHT,
            _ => return,
        };
        page.button(button, down, x, y, modifiers);
    });
    let p = page.clone();
    window.on_scrolled(move |x, y, dx, dy, modifiers| {
        if let Some(page) = p.get() {
            page.scrolled(x, y, dx, dy, flags(&modifiers));
        }
    });
    let p = page.clone();
    window.on_key(move |text, modifiers, down| {
        if let Some(page) = p.get() {
            page.key(&text, flags(&modifiers), down);
        }
    });
}

fn main() -> anyhow::Result<()> {
    let started = Instant::now();
    // Without this, CEF 156 to 159 share no frames on AMD graphics. Remove it
    // with CEF 160: https://github.com/chromiumembedded/cef/issues/4354
    if std::env::var_os("AMD_DEBUG").is_none() {
        // SAFETY: no other thread has started yet.
        unsafe { std::env::set_var("AMD_DEBUG", "nodcc") };
    }
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = Args::new();
    let mut engine = Engine::new();
    // CEF starts this program again for each of its other processes.
    let code = execute_process(
        Some(args.as_main_args()),
        Some(&mut engine),
        std::ptr::null_mut(),
    );
    if code >= 0 {
        std::process::exit(code);
    }

    let profile = profile()?;
    std::fs::create_dir_all(&profile)?;
    let profile = profile
        .to_str()
        .context("the profile's path is not UTF-8")?;
    let settings = Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        root_cache_path: profile.into(),
        cache_path: profile.into(),
        ..Default::default()
    };

    let mut graphics = WGPUSettings::default();
    graphics.backends = wgpu::Backends::VULKAN;
    graphics.device_required_features = wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_wgpu_30(WGPUConfiguration::Automatic(graphics))
        .select()?;
    let window = MainWindow::new()?;

    ensure!(
        initialize(
            Some(args.as_main_args()),
            Some(&settings),
            Some(&mut engine),
            std::ptr::null_mut(),
        ) == 1,
        "CEF did not start"
    );

    let url = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .unwrap_or_else(|| "https://bos.breadway.dev".into());
    let page = std::rc::Rc::new(OnceCell::new());
    connect(&window, &page);
    {
        let (page, weak) = (page.clone(), window.as_weak());
        window
            .window()
            .set_rendering_notifier(move |state, api| {
                if let (
                    slint::RenderingState::RenderingSetup,
                    slint::GraphicsAPI::WGPU30 { device, queue, .. },
                ) = (state, api)
                {
                    let gpu = gpu::Gpu::new(device.clone(), queue.clone());
                    let (page, weak, url) = (page.clone(), weak.clone(), url.clone());
                    // After this frame, when the window has its size.
                    Timer::single_shot(Duration::ZERO, move || {
                        page.get_or_init(|| Page::open(weak, gpu, &url));
                    });
                }
            })
            .map_err(|e| anyhow::anyhow!("no rendering notifier: {e}"))?;
    }

    let stats = Timer::default();
    if std::env::var_os("BREADWEB_STATS").is_some() {
        let (page, last, first) = (page.clone(), Cell::new(0), Cell::new(false));
        stats.start(
            TimerMode::Repeated,
            Duration::from_millis(1000),
            move || {
                if let Some(page) = page.get() {
                    let frames = page.frames.get();
                    if frames > 0 && !first.replace(true) {
                        eprintln!("stats: first frame within {:?}", started.elapsed());
                    }
                    eprintln!("stats: {} frames", frames - last.replace(frames));
                }
            },
        );
    }

    pump();
    window.run()?;

    // CEF must see the page go before it can stop.
    if let Some(page) = page.get()
        && !page.close()
    {
        let limit = Instant::now() + Duration::from_secs(3);
        while !page.closed() && Instant::now() < limit {
            do_message_loop_work();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    shutdown();
    Ok(())
}
