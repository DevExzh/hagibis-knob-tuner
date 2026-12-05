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
pub use macos::current;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::current;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::current;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub fn current() -> Option<ActiveApplication> {
    None
}
