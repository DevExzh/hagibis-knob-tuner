use super::ActiveApplication;
use std::sync::Mutex;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

struct Detector {
    connection: RustConnection,
    root: Window,
    active_window: Atom,
    window_pid: Atom,
}

static DETECTOR: Mutex<Option<Detector>> = Mutex::new(None);

pub fn current() -> Option<ActiveApplication> {
    let mut detector = DETECTOR.lock().ok()?;
    if detector.is_none() {
        *detector = Detector::new();
    }
    let result = detector.as_mut()?.query();
    match result {
        Ok(application) => application,
        Err(()) => {
            *detector = None;
            None
        }
    }
}

impl Detector {
    fn new() -> Option<Self> {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        let active_window = atom(&connection, "_NET_ACTIVE_WINDOW")?;
        let window_pid = atom(&connection, "_NET_WM_PID")?;
        Some(Self {
            connection,
            root,
            active_window,
            window_pid,
        })
    }

    fn query(&self) -> Result<Option<ActiveApplication>, ()> {
        let window = self
            .connection
            .get_property(false, self.root, self.active_window, AtomEnum::WINDOW, 0, 1)
            .map_err(|_| ())?
            .reply()
            .map_err(|_| ())?
            .value32()
            .and_then(|mut values| values.next());
        let Some(window) = window else {
            return Ok(None);
        };
        let pid = self
            .connection
            .get_property(false, window, self.window_pid, AtomEnum::CARDINAL, 0, 1)
            .map_err(|_| ())?
            .reply()
            .map_err(|_| ())?
            .value32()
            .and_then(|mut values| values.next());
        let Some(pid) = pid else {
            return Ok(None);
        };
        let executable = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
            .unwrap_or_default();
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                std::path::Path::new(&executable)
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            });
        Ok(name.map(|name| ActiveApplication {
            process_id: pid,
            name,
            executable,
            bundle_id: None,
        }))
    }
}

fn atom(connection: &RustConnection, name: &str) -> Option<Atom> {
    connection
        .intern_atom(false, name.as_bytes())
        .ok()?
        .reply()
        .ok()
        .map(|reply| reply.atom)
}
