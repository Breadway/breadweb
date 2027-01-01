//! External file drags. Winit reads the display socket; we dispatch only our
//! data device's queue. Clipboard offers are unrelated and never received.
use std::{
    fs::File,
    io::{self, Read},
    os::fd::AsFd,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use slint::winit_030::{
    WinitWindowAccessor,
    winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    },
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::Backend,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
    },
};

use crate::{Shell, web::Page};

const URI: &str = "text/uri-list";
const LIMIT: usize = 256 * 1024;

fn files(bytes: &[u8]) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    for line in std::str::from_utf8(bytes).ok()?.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (scheme, rest) = line.split_once(':')?;
        if !scheme.eq_ignore_ascii_case("file")
            || !rest.starts_with('/')
            || line.contains(['\\', '?', '#'])
            || line.contains(char::is_control)
        {
            return None;
        }
        if let Some(remote) = rest.strip_prefix("//") {
            if remote.starts_with("//") {
                return None;
            }
            let (host, path) = remote.split_once('/')?;
            if path.starts_with('/')
                || (!host.is_empty() && !host.eq_ignore_ascii_case("localhost"))
            {
                return None;
            }
        }
        let url = url::Url::parse(line).ok()?;
        let path = url
            .to_file_path()
            .ok()?
            .into_os_string()
            .into_string()
            .ok()?;
        if path.contains('\0') || path.starts_with("//") || paths.len() == 256 {
            return None;
        }
        paths.push(path);
    }
    (!paths.is_empty()).then_some(paths)
}

struct Transfer {
    pipe: File,
    bytes: Vec<u8>,
    deadline: Instant,
}

impl Transfer {
    fn receive(offer: &WlDataOffer) -> io::Result<Self> {
        let (transfer, writer) = Self::open()?;
        offer.receive(URI.into(), writer.as_fd());
        Ok(transfer)
    }

    fn open() -> io::Result<(Self, std::os::fd::OwnedFd)> {
        use rustix::{
            fs::{OFlags, fcntl_setfl},
            pipe::{PipeFlags, pipe_with},
        };
        let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
        fcntl_setfl(&reader, OFlags::NONBLOCK)?;
        Ok((
            Self {
                pipe: reader.into(),
                bytes: Vec::new(),
                deadline: Instant::now() + Duration::from_secs(5),
            },
            writer,
        ))
    }

    // None means try again next tick. Never give CEF a truncated list.
    fn poll(&mut self) -> Option<Vec<String>> {
        let mut buf = [0; 8192];
        while Instant::now() < self.deadline {
            match self.pipe.read(&mut buf) {
                Ok(0) => return Some(files(&self.bytes).unwrap_or_default()),
                Ok(n) if self.bytes.len() + n <= LIMIT => self.bytes.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return None,
                _ => break,
            }
        }
        Some(Vec::new())
    }
}

struct Drag {
    offer: WlDataOffer,
    serial: u32,
    position: (f64, f64),
    target: Option<(Rc<Page>, u64)>,
    transfer: Option<Transfer>,
}

impl Drag {
    fn motion(&mut self, shell: &Shell) {
        let target = shell.file_target(self.position.0, self.position.1);
        let entering = self.target.as_ref().is_none_or(|(old, epoch)| {
            target.as_ref().is_none_or(|(page, _, _)| {
                !Rc::ptr_eq(page, old) || page.file_epoch.get() != *epoch
            })
        });
        if entering {
            if let Some((page, _)) = self.target.take() {
                page.file_leave();
            }
            self.offer
                .accept(self.serial, target.as_ref().map(|_| URI.into()));
        }
        if let Some((page, x, y)) = target {
            page.file_over(x, y, entering);
            self.target = Some((page.clone(), page.file_epoch.get()));
        }
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        if let Some((page, _)) = self.target.take() {
            page.file_leave();
        }
        self.offer.destroy();
    }
}

struct State {
    shell: Rc<Shell>,
    surface: u32,
    drag: Option<Drag>,
}

impl State {
    fn read_drop(&mut self) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let Some(paths) = drag.transfer.as_mut().and_then(Transfer::poll) else {
            return;
        };
        let mut drag = self.drag.take().unwrap();
        if !paths.is_empty()
            && let Some((page, x, y)) = self.shell.file_target(drag.position.0, drag.position.1)
            && let Some((original, epoch)) = &drag.target
            && Rc::ptr_eq(original, &page)
            && *epoch == page.file_epoch.get()
        {
            drag.target.take();
            page.file_leave();
            page.file_drop(x, y, &paths);
            drag.offer.finish();
        }
    }
}

pub fn listen(window: &slint::Window, shell: Rc<Shell>) -> Option<slint::Timer> {
    window.with_winit_window(|window| {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(surface) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // SAFETY: the timer lives inside the window's lifetime, on its UI
        // thread. The guest backend borrows, but never disconnects, Winit's display.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        // SAFETY: Winit gave us a live wl_surface on this display.
        let surface = unsafe {
            wayland_client::backend::ObjectId::from_ptr(
                wayland_client::protocol::wl_surface::WlSurface::interface(),
                surface.surface.as_ptr().cast(),
            )
            .ok()?
        };
        let (globals, mut queue) = registry_queue_init::<State>(&conn).ok()?;
        let qh = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).ok()?;
        let seat: WlSeat = globals.bind(&qh, 1..=5, ()).ok()?;
        manager.get_data_device(&seat, &qh, ());
        let mut state = State {
            shell,
            surface: surface.protocol_id(),
            drag: None,
        };
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(16),
            move || {
                if queue.dispatch_pending(&mut state).is_err() {
                    state.drag = None;
                }
                state.read_drop();
                let _ = conn.flush();
            },
        );
        Some(timer)
    })?
}

delegate_noop!(State: ignore WlDataDeviceManager);
delegate_noop!(State: ignore WlSeat);

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[derive(Default)]
struct Offer {
    uri: AtomicBool,
}

impl Dispatch<WlDataOffer, Offer> for State {
    fn event(
        _: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        data: &Offer,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && mime_type == URI
        {
            data.uri.store(true, Ordering::Relaxed);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    wayland_client::event_created_child!(State, WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offer::default())]);

    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_data_device::Event;
        match event {
            Event::Selection { id: Some(id) } => id.destroy(),
            Event::Enter {
                id,
                serial,
                surface,
                x,
                y,
            } => {
                state.drag = None;
                let Some(offer) = id else {
                    return;
                };
                if surface.id().protocol_id() != state.surface
                    || !offer
                        .data::<Offer>()
                        .is_some_and(|d| d.uri.load(Ordering::Relaxed))
                {
                    offer.destroy();
                    return;
                }
                offer.set_actions(DndAction::Copy, DndAction::Copy);
                let mut drag = Drag {
                    offer,
                    serial,
                    position: (x, y),
                    transfer: None,
                    target: None,
                };
                drag.motion(&state.shell);
                state.drag = Some(drag);
            }
            Event::Motion { x, y, .. } => {
                if let Some(drag) = state.drag.as_mut()
                    && drag.transfer.is_none()
                {
                    drag.position = (x, y);
                    drag.motion(&state.shell);
                }
            }
            Event::Drop => {
                if let Some(drag) = state.drag.as_mut()
                    && drag.target.is_some()
                    && let Ok(transfer) = Transfer::receive(&drag.offer)
                {
                    drag.transfer = Some(transfer);
                } else {
                    state.drag = None;
                }
            }
            // A compositor can send leave immediately after drop, before EOF.
            Event::Leave if state.drag.as_ref().is_some_and(|d| d.transfer.is_none()) => {
                state.drag = None
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn local_uri_list() {
        assert_eq!(
            files(b"# comment\r\nfile:///a%20b\r\nfile://localhost/%E9%9B%AA%23.txt\r\n").unwrap(),
            ["/a b", "/雪#.txt"]
        );
        for invalid in [
            "https://example.org",
            "file://other/a",
            "file://localhost//a",
            "file:relative",
            "file:////remote/file",
            "file:///foo%00bar",
            "file:///foo?x",
            "file:///foo#bar",
            "file:///bad%FF",
            "/path",
        ] {
            assert_eq!(
                files(format!("file:///ok\n{invalid}").as_bytes()),
                None,
                "{invalid}"
            );
        }
    }

    #[test]
    fn wait_for_eof_without_blocking() {
        let (mut transfer, writer) = Transfer::open().unwrap();
        let mut writer = File::from(writer);
        writer.write_all(b"file:///a").unwrap();
        assert_eq!(transfer.poll(), None);
        writer.write_all(b"%20b").unwrap();
        drop(writer);
        assert_eq!(transfer.poll().unwrap(), ["/a b"]);
    }

    #[test]
    fn oversize_and_timeout_discard_everything() {
        let (mut transfer, writer) = Transfer::open().unwrap();
        transfer.bytes.resize(LIMIT, b'a');
        let mut writer = File::from(writer);
        writer.write_all(b"X").unwrap();
        assert!(transfer.poll().unwrap().is_empty());
        let (mut transfer, _writer) = Transfer::open().unwrap();
        transfer.deadline = Instant::now();
        assert!(transfer.poll().unwrap().is_empty());
    }
}
