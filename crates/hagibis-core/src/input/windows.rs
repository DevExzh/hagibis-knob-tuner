use super::Dispatcher;
use crate::device::{HidApi, KEYBOARD_USAGE, KEYBOARD_USAGE_PAGE, connected_devices};
use crate::runtime::RuntimeEvent;
use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static ENGAGED: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());
static HOOK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

struct Reader {
    device_id: String,
    path: String,
    pressed: [bool; 9],
}

struct MessageWindow {
    handle: HWND,
    instance: HINSTANCE,
    class_name: Vec<u16>,
    raw_input_registered: bool,
}

struct SuppressionHook {
    handle: *mut c_void,
}

pub fn run(dispatcher: Dispatcher) {
    let shared = dispatcher.shared.clone();
    let mut dispatcher = dispatcher;
    let mut readers = match create_readers() {
        Ok(readers) => readers,
        Err(error) => {
            shared.backend_failed(format!(
                "cannot access the UC1104 Raw Input keyboard: {error:#}"
            ));
            return;
        }
    };
    let window = match MessageWindow::create() {
        Ok(window) => window,
        Err(error) => {
            shared.backend_failed(format!("cannot initialize Windows Raw Input: {error:#}"));
            return;
        }
    };
    let hook = match SuppressionHook::install(&shared.input.engaged) {
        Ok(hook) => hook,
        Err(error) => {
            shared.backend_failed(format!("{error:#}"));
            return;
        }
    };

    shared.input.capture_ready.store(true, Ordering::Release);
    shared.backend_ready();

    let result = message_loop(&mut dispatcher, &mut readers);
    drop(hook);
    drop(window);
    if let Err(error) = result {
        shared.backend_failed(format!("{error:#}"));
    }
}

fn create_readers() -> Result<Vec<Reader>> {
    let api = HidApi::new().context("cannot initialize Raw Input device enumeration")?;
    let mut readers = Vec::new();
    for connected in connected_devices(&api) {
        if connected.ambiguous {
            bail!("cannot identify a UC1104 keyboard unambiguously");
        }
        let path = connected
            .keyboard_path
            .context("UC1104 keyboard interface not found for Raw Input")?;
        let path = normalize_interface_path(&path);
        if path.is_empty() {
            bail!("UC1104 keyboard interface has an empty path");
        }
        if readers.iter().any(|reader: &Reader| reader.path == path) {
            bail!("multiple UC1104 identities share the keyboard interface {path}");
        }
        readers.push(Reader {
            device_id: connected.id,
            path,
            pressed: [false; 9],
        });
    }
    if readers.is_empty() {
        bail!("no UC1104 keyboard is connected");
    }
    validate_raw_readers(&readers)?;
    Ok(readers)
}

fn validate_raw_readers(readers: &[Reader]) -> Result<()> {
    let mut count = 0_u32;
    let result = unsafe {
        GetRawInputDeviceList(
            std::ptr::null_mut(),
            &mut count,
            size_of::<RAWINPUTDEVICELIST>() as u32,
        )
    };
    if result == u32::MAX {
        bail!(
            "cannot enumerate Raw Input devices: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut devices = vec![RAWINPUTDEVICELIST::default(); count as usize];
    if count != 0 {
        let written = unsafe {
            GetRawInputDeviceList(
                devices.as_mut_ptr(),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            )
        };
        if written == u32::MAX {
            bail!(
                "cannot enumerate Raw Input devices: {}",
                std::io::Error::last_os_error()
            );
        }
        if written > devices.len() as u32 {
            bail!("Windows returned an invalid Raw Input device count");
        }
        devices.truncate(written as usize);
    }

    let mut matches = vec![0_u32; readers.len()];
    for device in devices
        .into_iter()
        .filter(|device| device.dwType == RIM_TYPEKEYBOARD)
    {
        let path = raw_device_name(device.hDevice)
            .context("cannot query a Raw Input keyboard interface name")?;
        let path = normalize_interface_path(&path);
        let matching = readers
            .iter()
            .enumerate()
            .filter(|(_, reader)| reader.path == path)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        if matching.len() > 1 {
            bail!("UC1104 Raw Input keyboard identity is ambiguous at {path}");
        }
        if let Some(index) = matching.first() {
            matches[*index] += 1;
        }
    }
    for (reader, matches) in readers.iter().zip(matches) {
        match matches {
            0 => bail!(
                "Raw Input keyboard interface not found for UC1104 device {}",
                reader.device_id
            ),
            1 => {}
            _ => bail!(
                "multiple Raw Input keyboards match UC1104 device {}",
                reader.device_id
            ),
        }
    }
    Ok(())
}

impl MessageWindow {
    fn create() -> Result<Self> {
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        if instance.is_null() {
            bail!(
                "cannot get the Windows module handle: {}",
                std::io::Error::last_os_error()
            );
        }
        let class_name = "HagibisRawInputMessageWindow"
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: instance,
            lpszClassName: class_name.as_ptr(),
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            bail!(
                "cannot register the Raw Input window class: {}",
                std::io::Error::last_os_error()
            );
        }
        let mut window = Self {
            handle: std::ptr::null_mut(),
            instance,
            class_name,
            raw_input_registered: false,
        };
        window.handle = unsafe {
            CreateWindowExW(
                0,
                window.class_name.as_ptr(),
                window.class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                window.instance,
                std::ptr::null(),
            )
        };
        if window.handle.is_null() {
            bail!(
                "cannot create the Raw Input message window: {}",
                std::io::Error::last_os_error()
            );
        }
        let device = RAWINPUTDEVICE {
            usUsagePage: KEYBOARD_USAGE_PAGE,
            usUsage: KEYBOARD_USAGE,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: window.handle,
        };
        if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
            bail!(
                "cannot register the Raw Input keyboard: {}",
                std::io::Error::last_os_error()
            );
        }
        window.raw_input_registered = true;
        Ok(window)
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        if self.raw_input_registered {
            let device = RAWINPUTDEVICE {
                usUsagePage: KEYBOARD_USAGE_PAGE,
                usUsage: KEYBOARD_USAGE,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: std::ptr::null_mut(),
            };
            unsafe {
                RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32);
            }
        }
        if !self.handle.is_null() {
            unsafe {
                DestroyWindow(self.handle);
            }
        }
        unsafe {
            UnregisterClassW(self.class_name.as_ptr(), self.instance);
        }
    }
}

impl SuppressionHook {
    fn install(engaged: &AtomicBool) -> Result<Self> {
        let engaged = std::ptr::from_ref(engaged).cast_mut();
        if ENGAGED
            .compare_exchange(
                std::ptr::null_mut(),
                engaged,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            bail!("the Windows keyboard hook is already installed");
        }
        let handle = unsafe {
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(suppression_callback),
                std::ptr::null_mut(),
                0,
            )
        };
        if handle.is_null() {
            let error = std::io::Error::last_os_error();
            ENGAGED.store(std::ptr::null_mut(), Ordering::Release);
            bail!("cannot install the Windows keyboard hook: {error}");
        }
        HOOK.store(handle, Ordering::Release);
        Ok(Self { handle })
    }
}

impl Drop for SuppressionHook {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.handle);
        }
        HOOK.store(std::ptr::null_mut(), Ordering::Release);
        ENGAGED.store(std::ptr::null_mut(), Ordering::Release);
    }
}

fn message_loop(dispatcher: &mut Dispatcher, readers: &mut [Reader]) -> Result<()> {
    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result < 0 {
            bail!(
                "Windows keyboard message loop failed: {}",
                std::io::Error::last_os_error()
            );
        }
        if result == 0 {
            bail!("the Windows Raw Input message loop stopped");
        }
        if message.message == WM_INPUT {
            handle_raw_input(message.lParam, dispatcher, readers)
                .context("Windows Raw Input keyboard capture failed")?;
            continue;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn handle_raw_input(
    parameter: isize,
    dispatcher: &mut Dispatcher,
    readers: &mut [Reader],
) -> Result<()> {
    let raw = read_raw_input(parameter)?;
    if raw.header.dwType != RIM_TYPEKEYBOARD {
        return Ok(());
    }
    let keyboard = unsafe { raw.data.keyboard };
    let code = u32::from(keyboard.VKey);
    let pressed = keyboard.Flags & RI_KEY_BREAK as u16 == 0;
    let Some(zone) = zone_for_code(code) else {
        reset_if_requested(dispatcher);
        return Ok(());
    };
    if !dispatcher.shared.input.engaged.load(Ordering::Acquire) {
        for reader in readers {
            reader.pressed = [false; 9];
        }
        reset_if_requested(dispatcher);
        return Ok(());
    }

    let path =
        raw_device_name(raw.header.hDevice).context("cannot identify the Raw Input keyboard")?;
    let path = normalize_interface_path(&path);
    if std::env::var_os("HAGIBIS_DEBUG_INPUT").is_some() {
        dispatcher.shared.send(RuntimeEvent::Log(format!(
            "os key event: code={code} pressed={pressed} device={path}"
        )));
    }
    let matching = readers
        .iter_mut()
        .filter(|reader| reader.path == path)
        .collect::<Vec<_>>();
    if matching.len() > 1 {
        bail!("UC1104 Raw Input keyboard identity is ambiguous at {path}");
    }
    let Some(reader) = matching.into_iter().next() else {
        if path.contains("vid_fff1") && path.contains("pid_00d9") {
            bail!("cannot correlate UC1104 Raw Input keyboard interface {path}");
        }
        reset_if_requested(dispatcher);
        return Ok(());
    };
    if reader.pressed[zone] == pressed {
        reset_if_requested(dispatcher);
        return Ok(());
    }
    reader.pressed[zone] = pressed;
    dispatcher.zone_for_device(&reader.device_id, zone, pressed);
    Ok(())
}

fn read_raw_input(parameter: isize) -> Result<RAWINPUT> {
    let handle = parameter as HRAWINPUT;
    let mut size = 0_u32;
    let result = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            std::ptr::null_mut(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if result == u32::MAX {
        bail!(
            "cannot size Raw Input data: {}",
            std::io::Error::last_os_error()
        );
    }
    if (size as usize) < size_of::<RAWINPUT>() {
        bail!("Windows returned incomplete Raw Input keyboard data");
    }
    let mut buffer = vec![0_u64; (size as usize).div_ceil(size_of::<u64>())];
    let copied = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            buffer.as_mut_ptr().cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if copied == u32::MAX {
        bail!(
            "cannot read Raw Input data: {}",
            std::io::Error::last_os_error()
        );
    }
    if copied != size || (copied as usize) < size_of::<RAWINPUT>() {
        bail!("Windows returned incomplete Raw Input keyboard data");
    }
    let raw = unsafe { buffer.as_ptr().cast::<RAWINPUT>().read() };
    if raw.header.dwSize != copied {
        bail!("Windows returned an invalid Raw Input packet size");
    }
    Ok(raw)
}

fn raw_device_name(device: *mut c_void) -> Result<String> {
    let mut length = 0_u32;
    let result = unsafe {
        GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, std::ptr::null_mut(), &mut length)
    };
    if result == u32::MAX {
        bail!(
            "GetRawInputDeviceInfoW failed: {}",
            std::io::Error::last_os_error()
        );
    }
    if length == 0 {
        bail!("GetRawInputDeviceInfoW returned an empty device name");
    }
    let mut buffer = vec![0_u16; length as usize];
    let copied = unsafe {
        GetRawInputDeviceInfoW(
            device,
            RIDI_DEVICENAME,
            buffer.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if copied == u32::MAX {
        bail!(
            "GetRawInputDeviceInfoW failed: {}",
            std::io::Error::last_os_error()
        );
    }
    let end = buffer
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(buffer.len());
    if end == 0 {
        bail!("GetRawInputDeviceInfoW returned an empty device name");
    }
    String::from_utf16(&buffer[..end]).context("Raw Input device name is not valid UTF-16")
}

fn normalize_interface_path(path: &str) -> String {
    let mut path = path
        .trim_end_matches('\0')
        .replace('/', "\\")
        .to_ascii_lowercase();
    if path.starts_with(r"\\??\") {
        path.replace_range(..5, r"\\?\");
    }
    path
}

fn reset_if_requested(dispatcher: &Dispatcher) {
    if dispatcher.shared.input.reset.swap(false, Ordering::AcqRel) {
        dispatcher.reset_mapper();
    }
}

unsafe extern "system" fn suppression_callback(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 {
        let message = wparam as u32;
        if matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) {
            let keyboard = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            if zone_for_code(keyboard.vkCode).is_some() {
                let engaged = ENGAGED.load(Ordering::Acquire);
                if !engaged.is_null() && unsafe { &*engaged }.load(Ordering::Acquire) {
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(HOOK.load(Ordering::Acquire), code, wparam, lparam) }
}

fn zone_for_code(code: u32) -> Option<usize> {
    if (124..=132).contains(&code) {
        Some((code - 124) as usize)
    } else {
        None
    }
}
