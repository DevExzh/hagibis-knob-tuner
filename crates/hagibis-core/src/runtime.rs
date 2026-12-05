use crate::config::Config;
use crate::device::{Controller, HidApi};
use crate::input::{self, BACKEND_READY, InputShared};
use crate::protocol::{Report, ZONE_COUNT};
use anyhow::{Context, Result, bail, ensure};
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

pub struct Shared {
    pub input: InputShared,
    events: Sender<RuntimeEvent>,
    backend_error: Mutex<Option<String>>,
    lifecycle: Mutex<()>,
    recovery_original: Mutex<Option<Vec<u32>>>,
    recovery_pending: AtomicBool,
}

impl Shared {
    pub fn send(&self, event: RuntimeEvent) {
        let _ = self.events.send(event);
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

    fn restoration_succeeded(&self) {
        if let Ok(mut original) = self.recovery_original.lock() {
            *original = None;
        }
        self.recovery_pending.store(false, Ordering::Release);
        self.input.engaged.store(false, Ordering::Release);
    }

    fn restoration_failed(&self, original: Vec<u32>) {
        if let Ok(mut saved) = self.recovery_original.lock() {
            *saved = Some(original);
        }
        self.recovery_pending.store(true, Ordering::Release);
        self.input.engaged.store(true, Ordering::Release);
    }
}

pub struct Driver {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<Result<(), String>>>>,
    controller: Mutex<Option<Arc<Mutex<Controller>>>>,
}

impl Driver {
    pub fn new(config: Config, events: Sender<RuntimeEvent>) -> Result<Self> {
        let shared = Arc::new(Shared {
            input: InputShared::new(config),
            events,
            backend_error: Mutex::new(None),
            lifecycle: Mutex::new(()),
            recovery_original: Mutex::new(None),
            recovery_pending: AtomicBool::new(false),
        });
        crate::application::spawn(Arc::downgrade(&shared)).context("cannot start app monitor")?;
        input::spawn(shared.clone())?;
        Ok(Self {
            shared,
            worker: Mutex::new(None),
            controller: Mutex::new(None),
        })
    }

    pub fn start(&self, config: Config) -> Result<()> {
        config.validate()?;
        *self
            .shared
            .input
            .config
            .write()
            .map_err(|_| anyhow::anyhow!("settings lock is poisoned"))? = config.clone();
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
            .map_err(|_| anyhow::anyhow!("lifecycle lock is poisoned"))?;
        if self.shared.recovery_pending.load(Ordering::Acquire) {
            self.recover_pending()?;
        }
        if self.shared.input.backend.load(Ordering::Acquire) != BACKEND_READY {
            bail!(self.shared.backend_error());
        }

        let api = HidApi::new().context("cannot initialize HID")?;
        let controller = Controller::open(&api)?;
        let mut original = Vec::new();
        for zone in 0..ZONE_COUNT {
            let response = controller.query(Report::key(zone)?)?;
            original.push(response.key_function());
        }
        if let Ok(mut saved) = self.shared.recovery_original.lock() {
            *saved = Some(original.clone());
        }

        let controller = Arc::new(Mutex::new(controller));
        self.shared.input.engaged.store(true, Ordering::Release);
        self.wait_for_capture()?;
        if let Err(error) = program_triggers(&controller) {
            return Err(self.rollback(&controller, &original, error));
        }
        self.shared.input.reset.store(true, Ordering::Release);
        self.shared.input.active.store(true, Ordering::Release);
        let shared = self.shared.clone();
        let worker_controller = controller.clone();
        let worker_original = original.clone();
        let worker = match std::thread::Builder::new()
            .name("hagibis-device".into())
            .spawn(move || {
                while shared.input.active.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(250));
                    if !shared.input.active.load(Ordering::Acquire) {
                        break;
                    }
                    if let Err(error) = worker_controller
                        .lock()
                        .map_err(|error| format!("device controller lock failed: {error}"))
                        .and_then(|controller| {
                            controller
                                .query(Report::profile())
                                .map_err(|error| format!("{error:#}"))
                        })
                    {
                        shared.send(RuntimeEvent::Error(format!("device disconnected: {error}")));
                        break;
                    }
                }
                shared.input.active.store(false, Ordering::Release);
                shared.input.reset.store(true, Ordering::Release);
                let result = restore(&worker_controller, &worker_original)
                    .map_err(|error| format!("{error:#}"));
                match &result {
                    Ok(()) => {
                        shared.restoration_succeeded();
                        shared.send(RuntimeEvent::Active(false));
                    }
                    Err(error) => {
                        shared.restoration_failed(worker_original);
                        shared.send(RuntimeEvent::RestoreFailed(error.clone()));
                    }
                }
                result
            }) {
            Ok(worker) => worker,
            Err(error) => {
                self.shared.input.active.store(false, Ordering::Release);
                let error = anyhow::Error::new(error).context("cannot start device monitor");
                return Err(self.rollback(&controller, &original, error));
            }
        };
        *self
            .worker
            .lock()
            .map_err(|_| anyhow::anyhow!("worker lock is poisoned"))? = Some(worker);
        *self
            .controller
            .lock()
            .map_err(|_| anyhow::anyhow!("device controller lock is poisoned"))? = Some(controller);
        self.shared.send(RuntimeEvent::Active(true));
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        self.shared.input.active.store(false, Ordering::Release);
        self.shared.input.reset.store(true, Ordering::Release);
        let result = self.finish_worker();
        let cleared = self
            .controller
            .lock()
            .map(|mut controller| {
                controller.take();
            })
            .map_err(|_| anyhow::anyhow!("device controller lock is poisoned"));
        result.and(cleared)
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
        let controller = self
            .controller
            .lock()
            .map_err(|_| anyhow::anyhow!("device controller lock is poisoned"))?
            .clone();
        if let Some(controller) = controller {
            return controller
                .lock()
                .map_err(|_| anyhow::anyhow!("device controller lock is poisoned"))?
                .query(report)
                .context("LED command failed");
        }
        let api = HidApi::new().context("cannot initialize HID for LED control")?;
        Controller::open(&api)?
            .query(report)
            .context("LED command failed")
    }

    fn recover_pending(&self) -> Result<()> {
        let original = self
            .shared
            .recovery_original
            .lock()
            .map_err(|_| anyhow::anyhow!("recovery lock is poisoned"))?
            .clone()
            .context("restoration is pending but no known-good assignments were saved")?;
        self.shared.input.engaged.store(true, Ordering::Release);
        if self.shared.input.backend.load(Ordering::Acquire) != BACKEND_READY {
            bail!(self.shared.backend_error());
        }
        self.wait_for_capture()?;
        let api = HidApi::new().context("cannot initialize HID for restoration")?;
        let controller = Arc::new(Mutex::new(Controller::open(&api)?));
        match restore(&controller, &original) {
            Ok(()) => {
                self.shared.restoration_succeeded();
                Ok(())
            }
            Err(error) => {
                self.shared.restoration_failed(original);
                Err(error)
            }
        }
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

    fn rollback(
        &self,
        controller: &Mutex<Controller>,
        original: &[u32],
        error: anyhow::Error,
    ) -> anyhow::Error {
        match restore(controller, original) {
            Ok(()) => {
                self.shared.restoration_succeeded();
                error
            }
            Err(restore_error) => {
                self.shared.restoration_failed(original.to_vec());
                error.context(format!("{restore_error:#}"))
            }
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
