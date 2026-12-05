use crate::runtime::{RuntimeEvent, Shared};
use serde::{Deserialize, Serialize};
use std::sync::Weak;
use std::time::Duration;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActiveApplication {
    pub process_id: u32,
    pub name: String,
    pub executable: String,
    pub bundle_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplicationChoice {
    pub name: String,
    pub identifier: String,
    pub executable: String,
    pub terminal: bool,
    pub icon_source: Option<std::path::PathBuf>,
}

pub struct ApplicationIcon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl ApplicationChoice {
    pub fn new(name: String, executable: String, bundle_id: Option<String>) -> Self {
        let identifier = bundle_id
            .filter(|identifier| !identifier.is_empty())
            .or_else(|| {
                std::path::Path::new(&executable)
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| name.clone());
        let terminal = is_terminal_identifier(&format!("{} {} {}", name, executable, identifier));
        let icon_source = (!executable.is_empty()).then(|| std::path::PathBuf::from(&executable));
        Self {
            name,
            identifier,
            executable,
            terminal,
            icon_source,
        }
    }

    pub fn launch_target(&self) -> String {
        if self.executable.contains(['/', '\\']) {
            self.executable.clone()
        } else if self.identifier.contains('.') {
            self.identifier.clone()
        } else if !self.executable.is_empty() {
            self.executable.clone()
        } else {
            self.identifier.clone()
        }
    }
}

impl From<&ActiveApplication> for ApplicationChoice {
    fn from(application: &ActiveApplication) -> Self {
        Self::new(
            application.name.clone(),
            application.executable.clone(),
            application.bundle_id.clone(),
        )
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn decode_icon(bytes: &[u8]) -> Option<ApplicationIcon> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let image = image::imageops::thumbnail(&image, 96, 96);
    Some(ApplicationIcon {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

pub fn is_terminal_identifier(identifier: &str) -> bool {
    let identifier = identifier.to_lowercase();
    [
        "terminal",
        "iterm",
        "ghostty",
        "alacritty",
        "kitty",
        "wezterm",
        "konsole",
        "xterm",
        "urxvt",
        "foot",
        "tilix",
        "terminator",
        "hyper",
        "tabby",
        "warp",
        "powershell",
        "pwsh",
    ]
    .iter()
    .any(|name| identifier.contains(name))
        || ["wt", "cmd", "st"].iter().any(|name| {
            identifier
                .rsplit(['/', '\\', '.', ' '])
                .next()
                .is_some_and(|part| part == *name)
        })
}

pub fn available() -> Vec<ApplicationChoice> {
    let mut applications = discover();
    applications.sort_by_key(|application| application.name.to_lowercase());
    let mut identifiers = std::collections::HashSet::new();
    applications.retain(|application| identifiers.insert(application.identifier.to_lowercase()));
    applications
}

pub fn spawn(shared: Weak<Shared>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("hagibis-application".into())
        .spawn(move || {
            let mut initialized = false;
            let mut previous = None;
            loop {
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                let current = current();
                let changed = shared
                    .input
                    .application
                    .read()
                    .map(|application| *application != current)
                    .unwrap_or(true);
                if changed || !initialized {
                    *shared
                        .input
                        .application
                        .write()
                        .unwrap_or_else(|error| error.into_inner()) = current.clone();
                    shared.send(RuntimeEvent::Application(current.clone()));
                    previous = current.clone();
                    initialized = true;
                }
                drop(shared);
                let delay = if previous.is_some() { 100 } else { 500 };
                std::thread::sleep(Duration::from_millis(delay));
            }
        })?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{current, discover, load_icon};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{current, discover, load_icon};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{current, discover, load_icon};

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn current() -> Option<ActiveApplication> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn discover() -> Vec<ApplicationChoice> {
    Vec::new()
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn load_icon(_source: &std::path::Path) -> Option<ApplicationIcon> {
    None
}
