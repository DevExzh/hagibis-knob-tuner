use crate::application::ActiveApplication;
use crate::config::{Config, Direction};
use crate::mapping::{Control, Effect, InputEvent, Mapper};
use crate::output::{self, Outcome};
use crate::runtime::{RuntimeEvent, Shared};
use anyhow::{Context, Result, bail};
use enigo::{Enigo, Settings};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub const BACKEND_STARTING: u8 = 0;
pub const BACKEND_READY: u8 = 1;
pub const BACKEND_FAILED: u8 = 2;

pub struct InputShared {
    pub active: AtomicBool,
    pub engaged: AtomicBool,
    pub reset: AtomicBool,
    pub capture_ready: AtomicBool,
    pub backend: AtomicU8,
    pub config: RwLock<Config>,
    pub application: RwLock<Option<ActiveApplication>>,
    pub mappers: std::sync::Mutex<std::collections::HashMap<String, Mapper>>,
}

impl InputShared {
    pub fn new(config: Config) -> Self {
        Self {
            active: AtomicBool::new(false),
            engaged: AtomicBool::new(false),
            reset: AtomicBool::new(true),
            capture_ready: AtomicBool::new(false),
            backend: AtomicU8::new(BACKEND_STARTING),
            config: RwLock::new(config),
            application: RwLock::new(None),
            mappers: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

pub fn spawn(shared: Arc<Shared>) -> Result<()> {
    let thread_shared = shared.clone();
    std::thread::Builder::new()
        .name("hagibis-input".into())
        .spawn(move || {
            let dispatcher = match Dispatcher::new(thread_shared.clone()) {
                Ok(dispatcher) => dispatcher,
                Err(error) => {
                    thread_shared
                        .backend_failed(format!("cannot initialize input output: {error:#}"));
                    return;
                }
            };
            #[cfg(not(target_os = "linux"))]
            run_hook(dispatcher);
            #[cfg(target_os = "linux")]
            run_evdev(dispatcher);
        })
        .context("cannot start input backend")?;

    let deadline = Instant::now() + Duration::from_secs(5);
    while shared.input.backend.load(Ordering::Acquire) == BACKEND_STARTING {
        if Instant::now() >= deadline {
            shared.backend_failed("input backend initialization timed out".into());
            bail!("input backend initialization timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if shared.input.backend.load(Ordering::Acquire) == BACKEND_FAILED {
        bail!(shared.backend_error());
    }
    Ok(())
}

struct Dispatcher {
    shared: Arc<Shared>,
    output: Sender<Effect>,
}

impl Dispatcher {
    fn new(shared: Arc<Shared>) -> Result<Self> {
        let mut enigo =
            Enigo::new(&Settings::default()).context("cannot create OS input emitter")?;
        let (output, receiver) = std::sync::mpsc::channel::<Effect>();
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name("hagibis-output".into())
            .spawn(move || {
                while let Ok(effect) = receiver.recv() {
                    match output::execute(&mut enigo, &effect) {
                        Ok(Outcome::Emitted) => {}
                        Ok(Outcome::Skipped(reason)) => {
                            worker_shared.send(RuntimeEvent::Log(format!("Skipped: {reason}")))
                        }
                        Err(error) => worker_shared
                            .send(RuntimeEvent::Error(format!("output failed: {error:#}"))),
                    }
                }
            })
            .context("cannot start output worker")?;
        Ok(Self { shared, output })
    }

    fn reset_mapper(&self) {
        self.shared
            .input
            .mappers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values_mut()
            .for_each(Mapper::reset);
    }

    fn zone_for_device(&mut self, device_id: &str, zone: usize, pressed: bool) {
        if zone > 8 {
            return;
        }
        if self.shared.input.reset.swap(false, Ordering::AcqRel) {
            self.reset_mapper();
        }
        if !self.shared.input.active.load(Ordering::Acquire) {
            self.reset_mapper();
            return;
        }
        self.shared.send(RuntimeEvent::Log(format!(
            "device {device_id} zone {zone} {}",
            if pressed { "pressed" } else { "released" }
        )));
        let event = match (zone, pressed) {
            (0, _) => InputEvent::Press(Control::Knob),
            (1..=4, _) => InputEvent::Press(Control::Key(zone - 1)),
            (5, true) => InputEvent::Rotate {
                direction: Direction::CounterClockwise,
                pressed_zone: false,
                at: Instant::now(),
            },
            (6, true) => InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: false,
                at: Instant::now(),
            },
            (7, true) => InputEvent::Rotate {
                direction: Direction::CounterClockwise,
                pressed_zone: true,
                at: Instant::now(),
            },
            (8, true) => InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: true,
                at: Instant::now(),
            },
            _ => return,
        };
        let event = if pressed {
            event
        } else if zone <= 4 {
            match event {
                InputEvent::Press(Control::Knob) => InputEvent::Release(Control::Knob),
                InputEvent::Press(Control::Key(index)) => InputEvent::Release(Control::Key(index)),
                _ => return,
            }
        } else {
            return;
        };
        let application = crate::application::current();
        let mut mappers = self
            .shared
            .input
            .mappers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mapper = mappers.entry(device_id.into()).or_default();
        let configured_id = (device_id != "default").then_some(device_id);
        let effect = self
            .shared
            .input
            .config
            .read()
            .map(|config| {
                mapper.handle(
                    event,
                    config.mapping_for(configured_id, application.as_ref()),
                )
            })
            .unwrap_or(None);
        drop(mappers);
        let Some(effect) = effect else {
            return;
        };
        self.shared.mark_activity();
        self.shared.send(RuntimeEvent::Action(format!(
            "{} ×{}: {}",
            effect.reason,
            effect.repetitions,
            effect.action.label()
        )));
        if self.output.send(effect).is_err() {
            self.shared
                .send(RuntimeEvent::Error("output worker stopped".into()));
        }
    }
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
fn run_hook(dispatcher: Dispatcher) {
    macos::run(dispatcher);
}

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
fn run_hook(dispatcher: Dispatcher) {
    windows::run(dispatcher);
}

#[cfg(target_os = "linux")]
fn run_evdev(mut dispatcher: Dispatcher) {
    let mut devices = match open_uc1104_keyboards() {
        Ok(devices) => devices,
        Err(error) => {
            dispatcher
                .shared
                .backend_failed(format!("cannot access the UC1104 evdev keyboard: {error}"));
            return;
        }
    };
    dispatcher.shared.backend_ready();
    let mut grabbed = false;
    loop {
        if !dispatcher.shared.input.engaged.load(Ordering::Acquire) {
            if grabbed {
                for (_, device) in &mut devices {
                    let _ = device.ungrab();
                }
                grabbed = false;
            }
            dispatcher
                .shared
                .input
                .capture_ready
                .store(false, Ordering::Release);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if !grabbed {
            let mut failed = None;
            for (_, device) in &mut devices {
                if let Err(error) = device.grab() {
                    failed = Some(error);
                    break;
                }
            }
            if let Some(error) = failed {
                for (_, device) in &mut devices {
                    let _ = device.ungrab();
                }
                dispatcher
                    .shared
                    .backend_failed(format!("cannot grab the UC1104 evdev keyboard: {error}"));
                return;
            }
            grabbed = true;
            dispatcher
                .shared
                .input
                .capture_ready
                .store(true, Ordering::Release);
        }
        let mut disconnected = None;
        for (device_id, device) in &mut devices {
            match device.fetch_events() {
                Ok(events) => {
                    for event in events {
                        if event.event_type() == evdev::EventType::KEY
                            && (183..=191).contains(&event.code())
                            && event.value() != 2
                        {
                            dispatcher.zone_for_device(
                                device_id,
                                (event.code() - 183) as usize,
                                event.value() == 1,
                            );
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => disconnected = Some(error),
            }
        }
        if let Some(error) = disconnected {
            for (_, device) in &mut devices {
                let _ = device.ungrab();
            }
            dispatcher
                .shared
                .backend_failed(format!("UC1104 evdev keyboard disconnected: {error}"));
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "linux")]
fn open_uc1104_keyboards() -> std::io::Result<Vec<(String, evdev::Device)>> {
    let api = crate::device::HidApi::new()?;
    let connected = crate::device::connected_devices(&api);
    let mut devices = Vec::new();
    for connected in connected {
        if connected.ambiguous {
            continue;
        }
        let Some(topology) = connected.topology else {
            continue;
        };
        for entry in std::fs::read_dir("/dev/input")?.flatten() {
            if crate::device::topology_from_device_path(&entry.path()).as_deref()
                != Some(topology.as_str())
            {
                continue;
            }
            let Ok(device) = evdev::Device::open(entry.path()) else {
                continue;
            };
            let id = device.input_id();
            if id.vendor() != crate::device::VENDOR_ID || id.product() != crate::device::PRODUCT_ID
            {
                continue;
            }
            let supports_triggers = device.supported_keys().is_some_and(|keys| {
                keys.contains(evdev::KeyCode::KEY_F13) && keys.contains(evdev::KeyCode::KEY_F21)
            });
            if supports_triggers && device.set_nonblocking(true).is_ok() {
                devices.push((connected.id.clone(), device));
                break;
            }
        }
    }
    if devices.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no UC1104 node with F13-F21 support; add the user to the input group",
        ));
    }
    Ok(devices)
}
