mod adblock;
mod browse;
mod clipboard;
mod downloads;
mod fields;
mod file_drop;
mod files;
mod gpu;
mod history;
mod icons;
mod keyguard;
mod keymap;
mod keys;
mod notes;
mod passkey;
mod passkeys;
mod passwords;
mod permissions;
mod question;
mod saves;
mod serve;
mod settings;
mod shell;
mod sponsor;
mod state;
mod store;
mod suggest;
mod theme;
mod vault;
mod web;
mod words;

use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use cef::{args::Args, rc::Rc, *};
use slint::{
    ComponentHandle, Timer, TimerMode,
    language::{KeyboardModifiers, PointerEventButton, PointerEventKind},
    wgpu_30::{WGPUConfiguration, WGPUSettings, wgpu},
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::event::{ElementState, MouseScrollDelta, WindowEvent},
    },
};

use shell::Shell;

mod ui {
    slint::include_modules!();
}
pub use ui::{
    BrowserItem, Hit, Icons, Keyboard, Library, LoginItem, MainWindow, MenuItem, PartItem, Passkey,
    SaveItem, SettingItem, SpaceItem, TabItem, Theme, Vault,
};

/// CEF and GLib can have work without a wakeup. Keep a low-rate idle fallback.
const LONGEST_WAIT: Duration = Duration::from_millis(250);

thread_local! {
    static PUMP: Timer = Timer::default();
    /// How often the window was drawn.
    static DRAWN: Cell<u64> = const { Cell::new(0) };
    static SHELL: RefCell<std::rc::Weak<Shell>> = RefCell::default();
    static PUMPING: Cell<bool> = const { Cell::new(false) };
    static PUMP_DUE: Cell<Option<Instant>> = const { Cell::new(None) };
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_main_context_iteration(context: *mut std::ffi::c_void, may_block: i32) -> i32;
}

/// Chromium's screen sharing talks to the desktop through GLib, whose events
/// nothing else in this program handles.
fn pump_glib() {
    // Not without end, in case there is always more.
    for _ in 0..20 {
        // SAFETY: null is the default context, and only this thread runs it.
        if unsafe { g_main_context_iteration(std::ptr::null_mut(), 0) } == 0 {
            break;
        }
    }
}

fn pump_in(delay: Duration) {
    let delay = delay.min(LONGEST_WAIT);
    let due = Instant::now() + delay;
    // An immediate request must preempt the fallback, never postpone it.
    if PUMP_DUE.get().is_some_and(|pending| pending <= due) {
        return;
    }
    PUMP_DUE.set(Some(due));
    PUMP.with(|timer| timer.start(TimerMode::SingleShot, delay, pump));
}

fn pump() {
    PUMP_DUE.set(None);
    if !PUMPING.replace(true) {
        pump_glib();
        do_message_loop_work();
        PUMPING.set(false);
    }
    pump_in(LONGEST_WAIT);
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
                // Chromium's own prompt cannot be seen, so the page asks.
                line.append_switch(Some(&"disable-chrome-login-prompt".into()));
                // Pages and their form controls follow the dark window.
                line.append_switch(Some(&"force-dark-mode".into()));
                // It cancels the file chooser when the page gets narrow, which the
                // chooser itself causes when windows are tiled. It is there for
                // tiny popup windows, and here those are tabs.
                let name = "disable-features".into();
                let others = CefString::from(&line.switch_value(Some(&name))).to_string();
                // Windowless CEF 158 crashes in IdentityDialogController when
                // showing FedCM verification. Let sites use fallback sign-in.
                let all = format!("FileChooserMinWindowSize,FedCm,{others}");
                line.append_switch_with_value(
                    Some(&name),
                    Some(&all.trim_end_matches(',').into()),
                );
                if line.has_switch(Some(&"ozone-platform".into())) == 0 {
                    line.append_switch_with_value(
                        Some(&"ozone-platform".into()),
                        Some(&"wayland".into()),
                    );
                }
                // Chromium only looks for a keyring in desktops that it knows.
                if line.has_switch(Some(&"password-store".into())) == 0 {
                    line.append_switch_with_value(
                        Some(&"password-store".into()),
                        Some(&"gnome-libsecret".into()),
                    );
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(EngineProcess::new())
        }

        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(fields::Fields::new())
        }
    }
}

wrap_browser_process_handler! {
    struct EngineProcess;

    impl BrowserProcessHandler {
        // breadweb was started again, such as for a link in another app.
        fn on_already_running_app_relaunch(
            &self,
            command_line: Option<&mut CommandLine>,
            folder: Option<&CefString>,
        ) -> i32 {
            let mut given = CefStringList::new();
            if let Some(line) = command_line {
                line.arguments(Some(&mut given));
            }
            let folder = PathBuf::from(folder.map(|f| f.to_string()).unwrap_or_default());
            let given: Vec<String> = given
                .into_iter()
                .map(|argument| given_address(OsStr::new(&argument), &folder))
                .collect();
            Timer::single_shot(Duration::ZERO, move || {
                let Some(shell) = SHELL.with_borrow(|s| s.upgrade()) else {
                    return;
                };
                for address in &given {
                    shell.open_from_outside(address);
                }
                shell.raise();
            });
            1
        }

        // Called from any thread.
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let delay = Duration::from_millis(delay_ms.max(0) as u64);
            let _ = slint::invoke_from_event_loop(move || pump_in(delay));
        }
    }
}

/// What to open for an argument, which may be a file.
fn given_address(given: &OsStr, folder: &std::path::Path) -> String {
    let file = folder.join(given);
    let text = given.to_string_lossy();
    if !text.contains("://")
        && file.exists()
        && let Ok(url) = url::Url::from_file_path(&file)
    {
        return url.into();
    }
    words::target(&text).map_or_else(|| text.into_owned(), |(address, _)| address)
}

fn launch_addresses(
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    folder: &std::path::Path,
) -> Vec<String> {
    let mut after_switches = false;
    let mut addresses = Vec::new();
    for argument in arguments {
        let argument = argument.as_ref();
        if !after_switches && argument == "--" {
            after_switches = true;
        } else if after_switches || !argument.as_encoded_bytes().starts_with(b"-") {
            addresses.push(given_address(argument, folder));
        }
    }
    addresses
}

/// Where CEF's resource files are: beside the executable in a build tree, or
/// in bakery's data directory (`$prefix/share/breadweb`).
fn cef_resources(exe_dir: &std::path::Path) -> Option<PathBuf> {
    if exe_dir.join("resources.pak").is_file() {
        return Some(exe_dir.to_path_buf());
    }
    let share = exe_dir.parent()?.join("share").join("breadweb");
    share.join("resources.pak").is_file().then_some(share)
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

fn connect(window: &MainWindow, all: &std::rc::Rc<Shell>) {
    let shell = std::rc::Rc::downgrade(all);
    window.on_page_resized(move || {
        if let Some(page) = shell.upgrade().and_then(|s| s.page()) {
            page.resized();
        }
    });
    let shell = std::rc::Rc::downgrade(all);
    window.on_page_focused(move |focused| {
        if let Some(page) = shell.upgrade().and_then(|s| s.page()) {
            page.focused(focused);
        }
    });
    let shell = std::rc::Rc::downgrade(all);
    window.on_pointer(move |kind, button, x, y, modifiers| {
        let Some(page) = shell.upgrade().and_then(|s| s.page()) else {
            return;
        };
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
    // Slint converts line deltas to pixels before hit testing. Keep the raw
    // notches for wheel scrolls. Pixel deltas are trackpad gestures, which
    // GTK and browser apps scale up before scrolling the page.
    let notches = std::rc::Rc::new(Cell::new(None));
    let pending = notches.clone();
    let physical = std::rc::Rc::new(Cell::new(None));
    let physical_event = physical.clone();
    window.window().on_winit_window_event(move |_, event| {
        pending.set(match event {
            WindowEvent::MouseWheel {
                delta: MouseScrollDelta::LineDelta(x, y),
                ..
            } => Some((*x, *y)),
            _ => None,
        });
        physical_event.set(match event {
            WindowEvent::KeyboardInput { event, .. } => {
                keys::physical(event).map(|key| (event.state == ElementState::Pressed, key))
            }
            _ => None,
        });
        EventResult::Propagate
    });
    let shell = std::rc::Rc::downgrade(all);
    window.on_scrolled(move |x, y, dx, dy, modifiers| {
        let shell = shell.upgrade();
        if let Some(shell) = &shell {
            shell.close_hints();
        }
        if let Some(page) = shell.and_then(|s| s.page()) {
            let (dx, dy) = match notches.take() {
                Some((x, y)) => (x * 120.0, y * 120.0),
                None => (dx * 2.5, dy * 2.5),
            };
            page.scrolled(x, y, dx, dy, flags(&modifiers));
        }
    });
    let shell = std::rc::Rc::downgrade(all);
    window.on_key(move |text, modifiers, down| {
        if let Some(page) = shell.upgrade().and_then(|s| s.page()) {
            let key = physical
                .take()
                .and_then(|(pressed, key)| (pressed == down).then_some(key));
            page.key(&text, flags(&modifiers), down, key);
        }
    });
}

/// Let breadd know of a panic, so that the user can report it. The message stays
/// out of it, since it can quote what the user has open.
fn report_panics() {
    use bread_utils::bug::panic::{Config, configure};
    configure(Config {
        app: "web".into(),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        socket: bread_shared::resolve_socket_path(),
        include_message: false,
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
    report_panics();

    let profile = profile()?;
    let command_line: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = keyguard::ensure_profile_opens(&profile, &command_line) {
        keyguard::tell_user(&error.to_string());
        std::process::exit(1);
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&profile)?;
    let folder = profile
        .to_str()
        .context("the profile's path is not UTF-8")?;
    let mut settings = Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        root_cache_path: folder.into(),
        cache_path: folder.into(),
        ..Default::default()
    };
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(cef_resources))
        .flatten()
    {
        let resources = dir.to_string_lossy().into_owned();
        let locales = dir.join("locales").to_string_lossy().into_owned();
        settings.resources_dir_path = resources.as_str().into();
        settings.locales_dir_path = locales.as_str().into();
    }

    let mut graphics = WGPUSettings::default();
    graphics.backends = wgpu::Backends::VULKAN;
    graphics.device_required_features = wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_wgpu_30(WGPUConfiguration::Automatic(graphics))
        .select()?;
    slint::set_xdg_app_id("breadweb")?;
    let window = MainWindow::new()?;

    let running = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut engine),
        std::ptr::null_mut(),
    ) == 1;
    // The breadweb that has this profile open was told what to open.
    let notified = sys::cef_resultcode_t::CEF_RESULT_CODE_NORMAL_EXIT_PROCESS_NOTIFIED;
    if !running && get_exit_code() == notified as i32 {
        return Ok(());
    }
    ensure!(running, "CEF did not start");
    adblock::set_profile(&profile);
    permissions::init(&profile);

    let look = theme::Watch::new();
    look.apply(&window);
    let looking = Timer::default();
    let weak = window.as_weak();
    looking.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        if let Some(window) = weak.upgrade() {
            look.apply(&window);
        }
    });

    theme::follow_motion(&window);

    let shell = Shell::new(&window, profile)?;
    connect(&window, &shell);
    SHELL.set(std::rc::Rc::downgrade(&shell));
    let _serving = serve::start(|request| {
        let shell = SHELL.with_borrow(|s| s.upgrade());
        shell.map_or_else(|| serde_json::json!({}), |s| s.answer_outside(request))
    });
    let folder = std::env::current_dir().unwrap_or_default();
    for address in launch_addresses(std::env::args_os().skip(1), &folder) {
        shell.open(&address);
    }
    let drops = std::rc::Rc::new(RefCell::new(None));
    let listener = drops.clone();
    let view = window.as_weak();
    let weak = std::rc::Rc::downgrade(&shell);
    window
        .window()
        .set_rendering_notifier(move |state, api| {
            if matches!(state, slint::RenderingState::AfterRendering) {
                DRAWN.set(DRAWN.get() + 1);
                web::drawn();
                let shell = weak.clone();
                if shell
                    .upgrade()
                    .and_then(|s| s.page())
                    .is_some_and(|p| p.paused())
                {
                    // Not while drawing.
                    Timer::single_shot(Duration::ZERO, move || {
                        if let Some(page) = shell.upgrade().and_then(|s| s.page()) {
                            page.resume();
                        }
                    });
                }
            }
            if let (
                slint::RenderingState::RenderingSetup,
                slint::GraphicsAPI::WGPU30 { device, queue, .. },
            ) = (state, api)
            {
                let gpu = gpu::Gpu::new(device.clone(), queue.clone());
                let shell = weak.clone();
                let view = view.clone();
                let listener = listener.clone();
                // After this frame, when the window has its size.
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(shell) = shell.upgrade() {
                        shell.start(gpu);
                        if let Some(window) = view.upgrade() {
                            let timer = file_drop::listen(window.window(), shell);
                            if timer.is_none() {
                                eprintln!("breadweb: no Wayland drop listener");
                            }
                            listener.replace(timer);
                        }
                    }
                });
            }
        })
        .map_err(|e| anyhow::anyhow!("no rendering notifier: {e}"))?;

    let stats = Timer::default();
    if std::env::var_os("BREADWEB_STATS").is_some() {
        let (last, first, drawn) = (Cell::new(0), Cell::new(false), Cell::new(0));
        stats.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let frames = web::frames();
            if frames > 0 && !first.replace(true) {
                eprintln!("stats: first frame within {:?}", started.elapsed());
            }
            let draws = DRAWN.get();
            let spent = gpu::spent();
            eprintln!(
                "stats: {} frames, window drawn {} times, frames took {:?} of which waiting {:?}",
                frames - last.replace(frames),
                draws - drawn.replace(draws),
                spent.0,
                spent.1,
            );
        });
    }

    pump();
    window.run()?;
    drops.take();

    // CEF must see every page go before it can stop.
    shell.close_all();
    let limit = Instant::now() + Duration::from_secs(5);
    while web::open_pages() > 0 && Instant::now() < limit {
        do_message_loop_work();
        std::thread::sleep(Duration::from_millis(5));
    }
    shutdown();
    Ok(())
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn cef_resources_are_found_beside_the_binary_or_in_bakery_share() {
        let root = std::env::temp_dir().join(format!("breadweb-cef-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert_eq!(cef_resources(&bin), None);
        std::fs::write(bin.join("resources.pak"), b"pak").unwrap();
        assert_eq!(cef_resources(&bin), Some(bin.clone()));
        std::fs::remove_file(bin.join("resources.pak")).unwrap();
        let share = root.join("share/breadweb");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("resources.pak"), b"pak").unwrap();
        assert_eq!(cef_resources(&bin), Some(share));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn every_launch_address_is_kept_in_order() {
        let addresses = launch_addresses(
            [
                "--password-store=basic",
                "https://one.test",
                "https://two.test",
            ],
            std::path::Path::new("/"),
        );
        assert_eq!(addresses, ["https://one.test", "https://two.test"]);
    }

    #[test]
    fn a_local_path_round_trips_without_becoming_a_fragment() {
        let root = std::env::temp_dir().join(format!("breadweb-path-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("-chapter #1?50%.html");
        std::fs::File::create_new(&file).unwrap();
        let addresses = launch_addresses([OsStr::new("--"), file.file_name().unwrap()], &root);
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&root).unwrap();
        let url = url::Url::parse(&addresses[0]).unwrap();
        assert_eq!(url.to_file_path().unwrap(), file);
        assert!(url.query().is_none() && url.fragment().is_none());
    }
}
