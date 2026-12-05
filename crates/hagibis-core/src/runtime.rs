use crate::config::{Config, LedStatusMode};
use crate::device::{ConnectedDevice, Controller, HidApi, connected_devices};
use crate::input::{self, BACKEND_READY, InputShared};
use crate::protocol::{Report, ZONE_COUNT};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum RuntimeEvent {
    Active(bool),
    Action(String),
    Log(String),
    Error(String),
    RestoreFailed(String),
    Application(Option<crate::application::ActiveApplication>),
}

#[derive(Clone)]
struct RecoveryState {
    connected: ConnectedDevice,
    original: Vec<u32>,
}

#[derive(Clone)]
struct DeviceState {
    connected: ConnectedDevice,
    controller: Arc<Mutex<Controller>>,
    original: Vec<u32>,
    original_led: Option<u8>,
}

impl DeviceState {
    fn recovery(&self) -> RecoveryState {
        RecoveryState {
            connected: self.connected.clone(),
            original: self.original.clone(),
        }
    }
}

#[derive(Default)]
struct Restoration {
    pending: Vec<RecoveryState>,
    errors: Vec<String>,
}

impl Restoration {
    fn attempt(&mut self, device: &DeviceState) {
        if let Err(error) = restore(&device.controller, &device.original) {
            self.failed(device.recovery(), error);
        }
    }

    fn failed(&mut self, recovery: RecoveryState, error: anyhow::Error) {
        self.errors
            .push(format!("{}: {error:#}", recovery.connected.id));
        self.pending.push(recovery);
    }

    fn finish(self, shared: &Shared) -> Result<()> {
        let Self { pending, errors } = self;
        shared.restoration_finished(pending);
        if errors.is_empty() {
            Ok(())
        } else {
            bail!("{}", errors.join("; "))
        }
    }
}

pub struct Shared {
    pub input: InputShared,
    events: Sender<RuntimeEvent>,
    backend_error: Mutex<Option<String>>,
    lifecycle: Mutex<()>,
    recovery_original: Mutex<BTreeMap<String, RecoveryState>>,
    recovery_pending: AtomicBool,
    activity_epoch: std::sync::atomic::AtomicU64,
    error_epoch: std::sync::atomic::AtomicU64,
}

impl Shared {
    pub fn send(&self, event: RuntimeEvent) {
        if matches!(
            event,
            RuntimeEvent::Error(_) | RuntimeEvent::RestoreFailed(_)
        ) {
            self.mark_error();
        }
        let _ = self.events.send(event);
    }

    pub fn mark_activity(&self) {
        self.activity_epoch.store(epoch_millis(), Ordering::Release);
    }

    fn mark_error(&self) {
        self.error_epoch.store(epoch_millis(), Ordering::Release);
    }

    pub fn backend_ready(&self) {
        let _guard = self
            .lifecycle
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _ = self.input.backend.compare_exchange(
            crate::input::BACKEND_STARTING,
            BACKEND_READY,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    pub fn backend_failed(&self, message: String) {
        let _guard = self
            .lifecycle
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Ok(mut error) = self.backend_error.lock() {
            *error = Some(message.clone());
        }
        self.input.capture_ready.store(false, Ordering::Release);
        self.input
            .backend
            .store(crate::input::BACKEND_FAILED, Ordering::Release);
        self.input.active.store(false, Ordering::Release);
        self.send(RuntimeEvent::Error(message));
    }

    pub fn backend_error(&self) -> String {
        self.backend_error
            .lock()
            .ok()
            .and_then(|error| error.clone())
            .unwrap_or_else(|| "input backend is unavailable".into())
    }

    fn save_recovery(&self, devices: &[DeviceState]) -> Result<()> {
        let mut saved = self
            .recovery_original
            .lock()
            .map_err(|_| anyhow!("recovery lock is poisoned"))?;
        *saved = devices
            .iter()
            .map(|device| (device.connected.id.clone(), device.recovery()))
            .collect();
        Ok(())
    }

    fn restoration_finished(&self, pending: Vec<RecoveryState>) {
        let recovery_pending = !pending.is_empty();
        if let Ok(mut saved) = self.recovery_original.lock() {
            *saved = pending
                .into_iter()
                .map(|recovery| (recovery.connected.id.clone(), recovery))
                .collect();
        }
        self.recovery_pending
            .store(recovery_pending, Ordering::Release);
        self.input
            .engaged
            .store(recovery_pending, Ordering::Release);
    }
}

pub struct Driver {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<Result<(), String>>>>,
    controllers: Mutex<Vec<DeviceState>>,
    selected_device: Mutex<Option<String>>,
}

impl Driver {
    pub fn new(config: Config, events: Sender<RuntimeEvent>) -> Result<Self> {
        let shared = Arc::new(Shared {
            input: InputShared::new(config),
            events,
            backend_error: Mutex::new(None),
            lifecycle: Mutex::new(()),
            recovery_original: Mutex::new(BTreeMap::new()),
            recovery_pending: AtomicBool::new(false),
            activity_epoch: std::sync::atomic::AtomicU64::new(0),
            error_epoch: std::sync::atomic::AtomicU64::new(0),
        });
        crate::application::spawn(Arc::downgrade(&shared)).context("cannot start app monitor")?;
        input::spawn(shared.clone())?;
        Ok(Self {
            shared,
            worker: Mutex::new(None),
            controllers: Mutex::new(Vec::new()),
            selected_device: Mutex::new(None),
        })
    }

    pub fn start(&self, config: Config) -> Result<()> {
        config.validate()?;
        *self
            .shared
            .input
            .config
            .write()
            .map_err(|_| anyhow!("settings lock is poisoned"))? = config.clone();
        if self.shared.input.active.load(Ordering::Acquire) {
            return Ok(());
        }
        let previous = self.finish_worker();
        if previous.is_err() && !self.shared.recovery_pending.load(Ordering::Acquire) {
            previous?;
        }
        let _lifecycle = self
            .shared
            .lifecycle
            .lock()
            .map_err(|_| anyhow!("lifecycle lock is poisoned"))?;
        if self.shared.recovery_pending.load(Ordering::Acquire) {
            self.recover_pending()?;
        }
        if self.shared.input.backend.load(Ordering::Acquire) != BACKEND_READY {
            bail!(self.shared.backend_error());
        }

        let api = HidApi::new().context("cannot initialize HID")?;
        let connected = connected_devices(&api);
        ensure!(!connected.is_empty(), "UC1104 vendor interface not found");
        let mut opened = Vec::with_capacity(connected.len());
        for connected in connected {
            let controller = Controller::open_connected(&api, &connected)
                .with_context(|| format!("cannot open UC1104 device {}", connected.id))?;
            opened.push((connected, controller));
        }

        let mut devices = Vec::with_capacity(opened.len());
        for (connected, controller) in opened {
            let mut original = Vec::with_capacity(ZONE_COUNT as usize);
            for zone in 0..ZONE_COUNT {
                let response = controller.query(Report::key(zone)?).with_context(|| {
                    format!(
                        "cannot read original assignment for device {} zone {zone}",
                        connected.id
                    )
                })?;
                original.push(response.key_function());
            }
            let original_led = controller
                .query(Report::led_effect())
                .ok()
                .map(|response| response.led_effect_value());
            devices.push(DeviceState {
                connected,
                controller: Arc::new(Mutex::new(controller)),
                original,
                original_led,
            });
        }
        self.shared.save_recovery(&devices)?;

        let mut worker_slot = self
            .worker
            .lock()
            .map_err(|_| anyhow!("worker lock is poisoned"))?;
        let mut controllers_slot = self
            .controllers
            .lock()
            .map_err(|_| anyhow!("device controller lock is poisoned"))?;
        self.shared.input.engaged.store(true, Ordering::Release);
        if let Err(error) = self.wait_for_capture() {
            return Err(self.rollback(&devices, error));
        }
        for device in &devices {
            if let Err(error) = program_triggers(&device.controller)
                .with_context(|| format!("cannot program UC1104 device {}", device.connected.id))
            {
                return Err(self.rollback(&devices, error));
            }
        }
        self.shared.input.reset.store(true, Ordering::Release);
        self.shared.input.active.store(true, Ordering::Release);
        let shared = self.shared.clone();
        let worker_devices = devices.clone();
        let worker = match std::thread::Builder::new()
            .name("hagibis-device".into())
            .spawn(move || {
                let mut led_cache = BTreeMap::new();
                'monitor: while shared.input.active.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(250));
                    if !shared.input.active.load(Ordering::Acquire) {
                        break;
                    }
                    for device in &worker_devices {
                        let result = device
                            .controller
                            .lock()
                            .map_err(|error| format!("device controller lock failed: {error}"))
                            .and_then(|controller| {
                                controller
                                    .query(Report::profile())
                                    .map_err(|error| format!("{error:#}"))
                            });
                        if let Err(error) = result {
                            shared.send(RuntimeEvent::Error(format!(
                                "device disconnected: {}: {error}",
                                device.connected.id
                            )));
                            break 'monitor;
                        }
                        update_led_status(&shared, device, &mut led_cache);
                    }
                }
                shared.input.active.store(false, Ordering::Release);
                restore_status_leds(&worker_devices, &mut led_cache);
                shared.input.reset.store(true, Ordering::Release);
                shared.input.reset.store(true, Ordering::Release);
                let result =
                    restore_all(&shared, &worker_devices).map_err(|error| format!("{error:#}"));
                match &result {
                    Ok(()) => shared.send(RuntimeEvent::Active(false)),
                    Err(error) => shared.send(RuntimeEvent::RestoreFailed(error.clone())),
                }
                result
            }) {
            Ok(worker) => worker,
            Err(error) => {
                self.shared.input.active.store(false, Ordering::Release);
                self.shared.input.reset.store(true, Ordering::Release);
                let error = anyhow::Error::new(error).context("cannot start device monitor");
                return Err(self.rollback(&devices, error));
            }
        };
        *worker_slot = Some(worker);
        *controllers_slot = devices;
        self.shared.send(RuntimeEvent::Active(true));
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        self.shared.input.active.store(false, Ordering::Release);
        self.shared.input.reset.store(true, Ordering::Release);
        let result = self.finish_worker();
        let cleared = self
            .controllers
            .lock()
            .map(|mut controllers| controllers.clear())
            .map_err(|_| anyhow!("device controller lock is poisoned"));
        result.and(cleared)
    }

    pub fn select_device(&self, device_id: Option<String>) {
        *self
            .selected_device
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = device_id;
    }

    pub fn update(&self, config: Config) -> Result<()> {
        config.validate()?;
        *self
            .shared
            .input
            .config
            .write()
            .map_err(|_| anyhow::anyhow!("settings lock is poisoned"))? = config.clone();
        Ok(())
    }

    pub fn read_led_effect(&self) -> Result<u8> {
        Ok(self.query_led(Report::led_effect())?.led_effect_value())
    }

    pub fn set_led_effect(&self, effect: u8) -> Result<u8> {
        let acknowledged = self.query_led(Report::set_led_effect(effect))?;
        ensure!(
            acknowledged.led_effect_value() == effect,
            "device acknowledged LED effect {} instead of {effect}",
            acknowledged.led_effect_value()
        );
        let actual = self.read_led_effect()?;
        ensure!(
            actual == effect,
            "device read back LED effect {actual} instead of {effect}"
        );
        Ok(actual)
    }

    fn query_led(&self, report: Report) -> Result<Report> {
        let selected = self
            .selected_device
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let controllers = self
            .controllers
            .lock()
            .map_err(|_| anyhow!("device controller lock is poisoned"))?
            .clone();
        if !controllers.is_empty() {
            let device = match selected.as_deref() {
                Some(selected) => controllers
                    .iter()
                    .find(|device| device.connected.id == selected)
                    .with_context(|| {
                        format!("selected UC1104 device '{selected}' is not active")
                    })?,
                None if controllers.len() == 1 => &controllers[0],
                None => {
                    bail!("multiple UC1104 devices are connected; select a device for LED control")
                }
            };
            return device
                .controller
                .lock()
                .map_err(|_| anyhow!("device controller lock is poisoned"))?
                .query(report)
                .context("LED command failed");
        }

        let api = HidApi::new().context("cannot initialize HID for LED control")?;
        let connected = connected_devices(&api);
        ensure!(!connected.is_empty(), "UC1104 vendor interface not found");
        let connected = match selected.as_deref() {
            Some(selected) => connected
                .iter()
                .find(|device| device.id == selected)
                .with_context(|| {
                    format!("selected UC1104 device '{selected}' is no longer connected")
                })?,
            None if connected.len() == 1 => &connected[0],
            None => bail!("multiple UC1104 devices are connected; select a device for LED control"),
        };
        Controller::open_connected(&api, connected)?
            .query(report)
            .context("LED command failed")
    }

    fn recover_pending(&self) -> Result<()> {
        let pending = self
            .shared
            .recovery_original
            .lock()
            .map_err(|_| anyhow!("recovery lock is poisoned"))?
            .values()
            .cloned()
            .collect::<Vec<_>>();
        ensure!(
            !pending.is_empty(),
            "restoration is pending but no known-good assignments were saved"
        );
        self.shared.input.engaged.store(true, Ordering::Release);
        if self.shared.input.backend.load(Ordering::Acquire) != BACKEND_READY {
            bail!(self.shared.backend_error());
        }
        self.wait_for_capture()?;
        let api = HidApi::new().context("cannot initialize HID for restoration")?;
        let connected = connected_devices(&api);
        let mut restoration = Restoration::default();
        for recovery in pending {
            let exact = connected.iter().find(|device| {
                device.id == recovery.connected.id && *device == &recovery.connected
            });
            let Some(connected) = exact else {
                restoration.failed(
                    recovery,
                    anyhow!(
                        "the original UC1104 identity is not connected; refusing to restore a replacement"
                    ),
                );
                continue;
            };
            match Controller::open_connected(&api, connected) {
                Ok(controller) => restoration.attempt(&DeviceState {
                    connected: recovery.connected.clone(),
                    controller: Arc::new(Mutex::new(controller)),
                    original: recovery.original.clone(),
                    original_led: None,
                }),
                Err(error) => {
                    let error = error.context(format!(
                        "cannot open UC1104 device {} for restoration",
                        recovery.connected.id
                    ));
                    restoration.failed(recovery, error);
                }
            }
        }
        restoration.finish(&self.shared)
    }

    fn wait_for_capture(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.shared.input.capture_ready.load(Ordering::Acquire) {
            if self.shared.input.backend.load(Ordering::Acquire) != BACKEND_READY {
                bail!(self.shared.backend_error());
            }
            if Instant::now() >= deadline {
                bail!("timed out waiting for input capture");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn rollback(&self, devices: &[DeviceState], error: anyhow::Error) -> anyhow::Error {
        match restore_all(&self.shared, devices) {
            Ok(()) => error,
            Err(restore_error) => error.context(format!("{restore_error:#}")),
        }
    }

    fn finish_worker(&self) -> Result<()> {
        let worker = self
            .worker
            .lock()
            .map_err(|_| anyhow::anyhow!("worker lock is poisoned"))?
            .take();
        if let Some(worker) = worker {
            return worker
                .join()
                .map_err(|_| anyhow::anyhow!("device monitor panicked"))?
                .map_err(anyhow::Error::msg);
        }
        Ok(())
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn update_led_status(shared: &Shared, device: &DeviceState, cache: &mut BTreeMap<String, u8>) {
    let Some(original) = device.original_led else {
        return;
    };
    let mode = shared
        .input
        .config
        .read()
        .map(|config| {
            config
                .devices
                .iter()
                .find(|configured| configured.id == device.connected.id)
                .map(|configured| configured.bindings.led_status)
                .unwrap_or(config.bindings.led_status)
        })
        .unwrap_or(LedStatusMode::Disabled);
    let now = epoch_millis();
    let error = shared.error_epoch.load(Ordering::Acquire);
    let activity = shared.activity_epoch.load(Ordering::Acquire);
    let desired =
        if error != 0 && now.saturating_sub(error) <= 1_000 && mode != LedStatusMode::Disabled {
            6
        } else if activity != 0
            && now.saturating_sub(activity) <= 350
            && matches!(
                mode,
                LedStatusMode::Activity | LedStatusMode::CustomModeAndActivity
            )
        {
            4
        } else if shared.input.active.load(Ordering::Acquire)
            && matches!(
                mode,
                LedStatusMode::CustomMode | LedStatusMode::CustomModeAndActivity
            )
        {
            8
        } else {
            original
        };
    if cache.get(&device.connected.id) == Some(&desired) {
        return;
    }
    if desired == original && !cache.contains_key(&device.connected.id) {
        cache.insert(device.connected.id.clone(), original);
        return;
    }
    match write_led(device, desired) {
        Ok(()) => {
            cache.insert(device.connected.id.clone(), desired);
        }
        Err(error) => {
            cache.insert(device.connected.id.clone(), desired);
            shared.send(RuntimeEvent::Log(format!(
                "LED status write failed for {}: {error:#}",
                device.connected.id
            )));
        }
    }
}

fn restore_status_leds(devices: &[DeviceState], cache: &mut BTreeMap<String, u8>) {
    for (device_id, effect) in std::mem::take(cache) {
        let Some(device) = devices
            .iter()
            .find(|device| device.connected.id == device_id)
        else {
            continue;
        };
        let Some(original) = device.original_led else {
            continue;
        };
        if effect != original {
            let _ = write_led(device, original);
        }
    }
}

fn write_led(device: &DeviceState, effect: u8) -> Result<()> {
    let controller = device
        .controller
        .lock()
        .map_err(|_| anyhow!("device controller lock is poisoned"))?;
    let acknowledged = controller.query(Report::set_led_effect(effect))?;
    ensure!(acknowledged.led_effect_value() == effect);
    let actual = controller.query(Report::led_effect())?;
    ensure!(actual.led_effect_value() == effect);
    Ok(())
}

fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn restore_all(shared: &Shared, devices: &[DeviceState]) -> Result<()> {
    let mut restoration = Restoration::default();
    for device in devices {
        restoration.attempt(device);
    }
    restoration.finish(shared)
}

fn program_triggers(controller: &Mutex<Controller>) -> Result<()> {
    let controller = controller
        .lock()
        .map_err(|error| anyhow::anyhow!("device controller lock failed: {error}"))?;
    for zone in 0..ZONE_COUNT {
        controller
            .query(Report::set_key(zone, 234 + u32::from(zone))?)
            .with_context(|| format!("cannot assign trigger for zone {zone}"))?;
    }
    Ok(())
}

fn restore(controller: &Mutex<Controller>, original: &[u32]) -> Result<()> {
    let controller = controller
        .lock()
        .map_err(|error| anyhow::anyhow!("device controller lock failed: {error}"))?;
    let mut retry = Vec::new();
    for (zone, function) in original.iter().enumerate() {
        let report = Report::set_key(zone as u8, *function)?;
        if controller
            .query_with_timeout(report, Duration::from_millis(500))
            .is_err()
        {
            retry.push(zone);
        }
    }
    let mut failures = Vec::new();
    for zone in retry {
        let report = Report::set_key(zone as u8, original[zone])?;
        if let Err(error) = controller.query_with_timeout(report, Duration::from_millis(500)) {
            failures.push(format!("zone {zone}: {error:#}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!(
            "failed to restore original assignments; reserved triggers may remain: {}",
            failures.join(", ")
        )
    }
}
