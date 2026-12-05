use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{PRODUCT_ID, VENDOR_ID};

const VENDOR_REPORT_DESCRIPTOR: [u8; 34] = [
    0x06, 0xfe, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x09, 0x02, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08,
    0x95, 0x40, 0x81, 0x02, 0x09, 0x03, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x91,
    0x02, 0xc0,
];

pub struct HidApi {
    devices: Vec<DeviceInfo>,
}

impl HidApi {
    pub fn new() -> io::Result<Self> {
        let mut names = Vec::new();
        for entry in fs::read_dir("/dev")? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("hidraw") {
                names.push(name.to_owned());
            }
        }
        names.sort();
        let devices = names
            .into_iter()
            .filter_map(|name| DeviceInfo::from_sysfs(&name))
            .collect();
        Ok(Self { devices })
    }

    pub fn device_list(&self) -> impl Iterator<Item = &DeviceInfo> {
        self.devices.iter()
    }
}

#[derive(Clone)]
pub struct DeviceInfo {
    vendor_id: u16,
    product_id: u16,
    usage_page: u16,
    usage: u16,
    interface_number: i32,
    path: PathBuf,
    serial_number: Option<String>,
    pub topology: Option<String>,
}

impl DeviceInfo {
    fn from_sysfs(name: &str) -> Option<Self> {
        let device_path = Path::new("/sys/class/hidraw").join(name).join("device");
        let uevent = fs::read_to_string(device_path.join("uevent")).ok()?;
        let (vendor_id, product_id) = parse_hid_id(&uevent)?;
        let descriptor = fs::read(device_path.join("report_descriptor")).unwrap_or_default();
        let (interface_number, usage_page, usage) = identify_descriptor(&descriptor);
        let topology = usb_topology(&device_path).map(|path| path.to_string_lossy().into_owned());
        let serial_number = topology.as_ref().and_then(|topology| {
            fs::read_to_string(Path::new(topology).join("serial"))
                .ok()
                .map(|serial| serial.trim().to_owned())
                .filter(|serial| !serial.is_empty())
        });
        Some(Self {
            vendor_id,
            product_id,
            usage_page,
            usage,
            interface_number,
            path: Path::new("/dev").join(name),
            serial_number,
            topology,
        })
    }

    pub fn vendor_id(&self) -> u16 {
        self.vendor_id
    }

    pub fn product_id(&self) -> u16 {
        self.product_id
    }

    pub fn usage_page(&self) -> u16 {
        self.usage_page
    }

    pub fn usage(&self) -> u16 {
        self.usage
    }

    pub fn interface_number(&self) -> i32 {
        self.interface_number
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn serial_number(&self) -> Option<&str> {
        self.serial_number.as_deref()
    }

    pub fn open_device(&self, _api: &HidApi) -> io::Result<PlatformDevice> {
        let file = OpenOptions::new().read(true).write(true).open(&self.path)?;
        Ok(PlatformDevice { file })
    }
}

pub struct PlatformDevice {
    file: File,
}

impl PlatformDevice {
    pub fn read_timeout(&self, buffer: &mut [u8], timeout_ms: i32) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }

        let started = Instant::now();
        let mut remaining_ms = timeout_ms;
        let mut poll_fd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };

        loop {
            poll_fd.revents = 0;
            let result = unsafe { libc::poll(&mut poll_fd, 1, remaining_ms) };
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    if timeout_ms < 0 {
                        continue;
                    }
                    let total_ms = timeout_ms as u128;
                    let elapsed_ms = started.elapsed().as_millis();
                    if elapsed_ms >= total_ms {
                        return Ok(0);
                    }
                    remaining_ms = (total_ms - elapsed_ms).min(i32::MAX as u128) as i32;
                    continue;
                }
                return Err(error);
            }
            if result == 0 {
                return Ok(0);
            }
            if poll_fd.revents & libc::POLLNVAL != 0 {
                return Err(io::Error::from_raw_os_error(libc::EBADF));
            }
            if poll_fd.revents & libc::POLLERR != 0 {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            if poll_fd.revents & (libc::POLLIN | libc::POLLPRI) == 0 {
                if poll_fd.revents & libc::POLLHUP != 0 {
                    return Err(io::Error::from_raw_os_error(libc::EPIPE));
                }
                return Ok(0);
            }
            break;
        }

        let mut file = &self.file;
        loop {
            match file.read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }

    pub fn write(&self, buffer: &[u8]) -> io::Result<usize> {
        let mut file = &self.file;
        loop {
            match file.write(buffer) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
}

pub fn matching_devices(api: &HidApi) -> impl Iterator<Item = DeviceInfo> {
    api.device_list()
        .filter(|info| info.vendor_id() == VENDOR_ID && info.product_id() == PRODUCT_ID)
        .cloned()
}

pub fn find(api: &HidApi, usage_page: u16, usage: u16) -> Option<DeviceInfo> {
    matching_devices(api).find(|info| info.usage_page() == usage_page && info.usage() == usage)
}

pub fn topology_from_device_path(device_path: &Path) -> Option<String> {
    usb_topology(device_path).map(|path| path.to_string_lossy().into_owned())
}

fn usb_topology(device_path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(device_path).ok()?;
    for ancestor in path.ancestors() {
        if fs::read_to_string(ancestor.join("devtype"))
            .is_ok_and(|devtype| devtype.trim() == "usb_device")
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn parse_hid_id(uevent: &str) -> Option<(u16, u16)> {
    let hid_id = uevent
        .lines()
        .find_map(|line| line.strip_prefix("HID_ID="))?;
    let mut fields = hid_id.split(':');
    fields.next()?;
    let vendor_id = parse_hex_u16(fields.next()?)?;
    let product_id = parse_hex_u16(fields.next()?)?;
    if fields.next().is_some() {
        return None;
    }
    Some((vendor_id, product_id))
}

fn parse_hex_u16(field: &str) -> Option<u16> {
    u32::from_str_radix(field, 16).ok()?.try_into().ok()
}

fn identify_descriptor(descriptor: &[u8]) -> (i32, u16, u16) {
    if descriptor == VENDOR_REPORT_DESCRIPTOR.as_slice() {
        (3, 0xfffe, 1)
    } else if descriptor.starts_with(&[0x05, 0x01, 0x09, 0x06]) {
        (1, 1, 6)
    } else if descriptor.starts_with(&[0x05, 0x01, 0x09, 0x02]) {
        (0, 1, 2)
    } else if descriptor.starts_with(&[0x05, 0x0c, 0x09, 0x01]) {
        (2, 12, 1)
    } else {
        (-1, 0, 0)
    }
}
