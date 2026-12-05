use crate::protocol::{REPORT_LEN, Report};
use anyhow::{Context, Result, bail};
#[cfg(not(target_os = "linux"))]
pub use hidapi::HidApi;
#[cfg(not(target_os = "linux"))]
use hidapi::{DeviceInfo, HidDevice};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{HidApi, matching_devices};
#[cfg(target_os = "linux")]
use linux::{PlatformDevice, find};
use std::time::Duration;

#[cfg(not(target_os = "linux"))]
type PlatformDevice = HidDevice;

pub const VENDOR_ID: u16 = 0xfff1;
pub const PRODUCT_ID: u16 = 0x00d9;
pub const VENDOR_USAGE_PAGE: u16 = 0xfffe;
pub const VENDOR_USAGE: u16 = 1;
pub const KEYBOARD_USAGE_PAGE: u16 = 1;
pub const KEYBOARD_USAGE: u16 = 6;

pub struct Controller {
    device: PlatformDevice,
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
