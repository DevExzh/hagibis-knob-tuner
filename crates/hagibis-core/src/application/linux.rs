use super::{ActiveApplication, ApplicationChoice, ApplicationIcon, decode_icon};
use std::path::{Path, PathBuf};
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

pub fn discover() -> Vec<ApplicationChoice> {
    let mut roots = vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from("/var/lib/flatpak/exports/share/applications"),
    ];
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(PathBuf::from(data).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".local/share/applications"));
        roots.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    roots
        .iter()
        .flat_map(|root| std::fs::read_dir(root).into_iter().flatten().flatten())
        .filter_map(|entry| {
            let path = entry.path();
            (path
                .extension()
                .is_some_and(|extension| extension == "desktop"))
            .then_some(path)
        })
        .filter_map(|path| desktop_application(&path))
        .collect()
}

fn desktop_application(path: &Path) -> Option<ApplicationChoice> {
    let contents = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = None;
    let mut executable = None;
    let mut fallback_executable = None;
    let mut icon = None;
    let mut hidden = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "Name" => name = Some(value.to_owned()),
            "Exec" => executable = desktop_executable(value),
            "TryExec" => fallback_executable = desktop_executable(value),
            "Icon" => icon = Some(value.to_owned()),
            "NoDisplay" | "Hidden" if value == "true" => hidden = true,
            _ => {}
        }
    }
    if hidden {
        return None;
    }
    let executable = executable.or(fallback_executable)?;
    let mut application = ApplicationChoice::new(name?, executable, None);
    application.icon_source = icon.and_then(|icon| resolve_icon(&icon));
    Some(application)
}

fn resolve_icon(icon: &str) -> Option<PathBuf> {
    let path = Path::new(icon);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    let file_name = if path.extension().is_some() {
        icon.to_owned()
    } else {
        format!("{icon}.png")
    };
    for directory in [
        "/usr/share/icons/hicolor/96x96/apps",
        "/usr/share/icons/hicolor/64x64/apps",
        "/usr/share/icons/hicolor/48x48/apps",
        "/usr/share/icons/hicolor/128x128/apps",
        "/usr/share/icons/hicolor/256x256/apps",
        "/usr/local/share/icons/hicolor/96x96/apps",
        "/usr/share/pixmaps",
    ] {
        let path = Path::new(directory).join(&file_name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

pub fn load_icon(source: &Path) -> Option<ApplicationIcon> {
    decode_icon(&std::fs::read(source).ok()?)
}

fn desktop_executable(command: &str) -> Option<String> {
    command.split_whitespace().find_map(|part| {
        let part = part.trim_matches(['\"', '\'']);
        (part != "env"
            && !part.starts_with(['-', '%'])
            && !(part.contains('=') && !part.starts_with('/')))
        .then(|| part.to_owned())
    })
}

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
