use crate::protocol::{REPORT_LEN, Report};
use anyhow::{Context, Result, bail};
#[cfg(not(target_os = "linux"))]
pub use hidapi::HidApi;
#[cfg(not(target_os = "linux"))]
use hidapi::{DeviceInfo, HidDevice};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux::{DeviceInfo, PlatformDevice, find};
#[cfg(target_os = "linux")]
pub use linux::{HidApi, matching_devices, topology_from_device_path};
use std::time::Duration;

#[cfg(not(target_os = "linux"))]
type PlatformDevice = HidDevice;

pub const VENDOR_ID: u16 = 0xfff1;
pub const PRODUCT_ID: u16 = 0x00d9;
pub const VENDOR_USAGE_PAGE: u16 = 0xfffe;
pub const VENDOR_USAGE: u16 = 1;
pub const KEYBOARD_USAGE_PAGE: u16 = 1;
pub const KEYBOARD_USAGE: u16 = 6;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectedDevice {
    pub id: String,
    pub path: String,
    pub keyboard_path: Option<String>,
    pub serial_number: Option<String>,
    pub topology: Option<String>,
    pub ambiguous: bool,
}

impl ConnectedDevice {
    pub fn label(&self) -> String {
        if self.ambiguous {
            return "UC1104 · ambiguous identity".into();
        }
        if let Some(serial) = &self.serial_number {
            return format!("UC1104 · {serial}");
        }
        if let Some(topology) = &self.topology {
            return format!("UC1104 · {topology}");
        }
        let suffix = if self.id.len() > 8 {
            &self.id[self.id.len() - 8..]
        } else {
            &self.id
        };
        format!("UC1104 · session {suffix}")
    }
}

pub struct Controller {
    device: PlatformDevice,
}

pub fn connected_devices(api: &HidApi) -> Vec<ConnectedDevice> {
    let mut groups = std::collections::BTreeMap::new();
    for info in matching_devices(api) {
        let path = info.path().to_string_lossy().into_owned();
        #[cfg(target_os = "linux")]
        let topology = interface_topology(api, &info);
        #[cfg(not(target_os = "linux"))]
        let topology = interface_topology(api, info);
        let serial_number = info
            .serial_number()
            .map(str::to_owned)
            .filter(|serial| !serial.trim().is_empty());
        let id = serial_number
            .clone()
            .or_else(|| topology.clone())
            .unwrap_or_else(|| path.clone());
        let vendor = info.usage_page() == VENDOR_USAGE_PAGE && info.usage() == VENDOR_USAGE;
        let keyboard = info.usage_page() == KEYBOARD_USAGE_PAGE && info.usage() == KEYBOARD_USAGE;
        let entry = groups.entry(id.clone()).or_insert_with(|| ConnectedDevice {
            id,
            path: String::new(),
            keyboard_path: None,
            serial_number: None,
            topology: None,
            ambiguous: false,
        });
        if entry.serial_number.is_none() {
            entry.serial_number = serial_number;
        }
        if entry.topology.is_none() {
            entry.topology = topology;
        }
        if vendor {
            if !entry.path.is_empty() && entry.path != path {
                entry.ambiguous = true;
            }
            entry.path = path.clone();
        }
        if keyboard {
            entry.keyboard_path = Some(path);
        }
    }
    groups
        .into_values()
        .filter(|device| !device.path.is_empty())
        .collect()
}

#[cfg(target_os = "macos")]
fn interface_topology(api: &HidApi, info: impl std::borrow::Borrow<DeviceInfo>) -> Option<String> {
    info.borrow()
        .open_device(api)
        .ok()?
        .get_location_id()
        .ok()
        .map(|location| format!("usb:{location:08x}"))
}

#[cfg(target_os = "windows")]
fn interface_topology(api: &HidApi, info: impl std::borrow::Borrow<DeviceInfo>) -> Option<String> {
    info.borrow()
        .open_device(api)
        .ok()?
        .get_container_id()
        .ok()
        .map(|container| {
            format!(
                "usb:{:08x}-{:04x}-{:04x}-{}",
                container.data1,
                container.data2,
                container.data3,
                container
                    .data4
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            )
        })
}

#[cfg(target_os = "linux")]
fn interface_topology(_api: &HidApi, info: impl std::borrow::Borrow<DeviceInfo>) -> Option<String> {
    info.borrow().topology.clone()
}

impl Controller {
    pub fn open(api: &HidApi) -> Result<Self> {
        let info = find(api, VENDOR_USAGE_PAGE, VENDOR_USAGE)
            .context("UC1104 vendor interface not found")?;
        let device = info
            .open_device(api)
            .context("cannot open UC1104; quit the stock Hagibis app and try again")?;
        Ok(Self { device })
    }

    pub fn open_connected(api: &HidApi, connected: &ConnectedDevice) -> Result<Self> {
        if connected.ambiguous {
            bail!("multiple UC1104 interfaces have ambiguous identity");
        }
        let info = matching_devices(api)
            .filter(|info| info.usage_page() == VENDOR_USAGE_PAGE && info.usage() == VENDOR_USAGE)
            .find(|info| info.path().to_string_lossy() == connected.path)
            .context("UC1104 vendor interface is no longer connected")?;
        let device = info
            .open_device(api)
            .context("cannot open UC1104; quit the stock Hagibis app and try again")?;
        Ok(Self { device })
    }

    pub fn query(&self, report: Report) -> Result<Report> {
        self.query_with_timeout(report, Duration::from_secs(2))
    }

    pub fn query_with_timeout(&self, report: Report, timeout: Duration) -> Result<Report> {
        self.write(report)?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                bail!("timed out waiting for command 0x{:02x}", report.command());
            }
            let mut buffer = [0; REPORT_LEN];
            let count = self
                .device
                .read_timeout(
                    &mut buffer,
                    remaining.as_millis().min(i32::MAX as u128) as i32,
                )
                .context("failed to read UC1104 report")?;
            if count == 0 {
                continue;
            }
            let Ok(response) = Report::decode(&buffer[..count]) else {
                continue;
            };
            if response.command() == report.command()
                && response.access() == report.access() | 0x10
                && (report.command() != 0x10 || response.zone() == report.zone())
            {
                return Ok(response);
            }
        }
    }

    pub fn read(&self, timeout_ms: i32) -> Result<Option<Report>> {
        let mut buffer = [0; REPORT_LEN];
        let count = self
            .device
            .read_timeout(&mut buffer, timeout_ms)
            .context("failed to read UC1104 report")?;
        if count == 0 {
            return Ok(None);
        }
        Report::decode(&buffer[..count]).map(Some)
    }

    pub fn write(&self, report: Report) -> Result<()> {
        let encoded = report.encode();
        let mut output = [0; REPORT_LEN + 1];
        output[1..].copy_from_slice(&encoded);
        let written = self
            .device
            .write(&output)
            .context("failed to write UC1104 report")?;
        if written != output.len() {
            bail!("short HID write: {} of {} bytes", written, output.len());
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
pub fn matching_devices(api: &HidApi) -> impl Iterator<Item = &DeviceInfo> {
    api.device_list()
        .filter(|info| info.vendor_id() == VENDOR_ID && info.product_id() == PRODUCT_ID)
}

#[cfg(not(target_os = "linux"))]
fn find(api: &HidApi, usage_page: u16, usage: u16) -> Option<&DeviceInfo> {
    matching_devices(api).find(|info| info.usage_page() == usage_page && info.usage() == usage)
}
