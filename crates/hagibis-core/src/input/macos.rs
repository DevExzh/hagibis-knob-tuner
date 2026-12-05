use super::Dispatcher;
use crate::device::{
    HidApi, KEYBOARD_USAGE, KEYBOARD_USAGE_PAGE, connected_devices, matching_devices,
};
use crate::runtime::{RuntimeEvent, Shared};
use anyhow::{Context, Result};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};

type Ref = *mut c_void;
type Callback = dyn FnMut(i64, u32) -> bool;

static CALLBACK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: unsafe extern "C" fn(Ref, u32, Ref, Ref) -> Ref,
        user_info: Ref,
    ) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventSetType(event: Ref, kind: u32);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(allocator: Ref, tap: Ref, order: u64) -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: Ref;
}

pub fn run(dispatcher: Dispatcher) {
    let shared = dispatcher.shared.clone();
    let dispatcher = Mutex::new(dispatcher);
    let callback: Box<Callback> = Box::new(move |code, kind| {
        let Ok(dispatcher) = dispatcher.lock() else {
            return false;
        };
        if std::env::var_os("HAGIBIS_DEBUG_INPUT").is_some() {
            dispatcher.shared.send(RuntimeEvent::Log(format!(
                "os key event: code={code} type={kind}"
            )));
        }
        if zone_for_code(code).is_some() && dispatcher.shared.input.engaged.load(Ordering::Acquire)
        {
            true
        } else {
            if dispatcher.shared.input.reset.swap(false, Ordering::AcqRel) {
                dispatcher.reset_mapper();
            }
            false
        }
    });
    let pointer = Box::into_raw(Box::new(callback)).cast::<c_void>();
    if CALLBACK
        .compare_exchange(
            std::ptr::null_mut(),
            pointer,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        unsafe { drop(Box::from_raw(pointer.cast::<Box<Callback>>())) };
        shared.backend_failed("the macOS input tap is already installed".into());
        return;
    }

    let mask = (1_u64 << 10) | (1_u64 << 11);
    let tap = unsafe { CGEventTapCreate(1, 0, 0, mask, raw_callback, std::ptr::null_mut()) };
    if tap.is_null() {
        finish(pointer);
        shared.backend_failed(
            "cannot create the macOS event tap; grant Accessibility and Input Monitoring access"
                .into(),
        );
        return;
    }
    unsafe {
        let source = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
        if source.is_null() {
            finish(pointer);
            shared.backend_failed("cannot create the macOS event-tap run-loop source".into());
            return;
        }
        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
        TAP.store(tap, Ordering::Release);
        CGEventTapEnable(tap, true);
        let raw_shared = shared.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("hagibis-macos-hid".into())
            .spawn(move || {
                if let Err(error) = raw_capture(raw_shared.clone()) {
                    raw_shared.backend_failed(format!("raw keyboard capture stopped: {error:#}"));
                }
            })
        {
            finish(pointer);
            shared.backend_failed(format!("cannot start raw keyboard capture: {error}"));
            return;
        }
        shared.backend_ready();
        CFRunLoopRun();
    }
    finish(pointer);
    shared.backend_failed("the macOS event tap stopped".into());
}

fn raw_capture(shared: Arc<Shared>) -> Result<()> {
    let mut dispatcher = Dispatcher::new(shared.clone())?;
    let api = HidApi::new().context("cannot initialize raw keyboard input")?;
    let mut readers = Vec::new();
    for connected in connected_devices(&api) {
        if connected.ambiguous {
            anyhow::bail!("cannot identify a UC1104 keyboard unambiguously");
        }
        let keyboard_path = connected
            .keyboard_path
            .context("UC1104 keyboard interface not found for raw input")?;
        let info = matching_devices(&api)
            .find(|info| {
                info.usage_page() == KEYBOARD_USAGE_PAGE
                    && info.usage() == KEYBOARD_USAGE
                    && info.path().to_string_lossy() == keyboard_path
            })
            .context("UC1104 keyboard interface not found for raw input")?;
        let device = info
            .open_device(&api)
            .context("cannot open UC1104 for raw keyboard input")?;
        readers.push((connected.id, device, [false; 9]));
    }
    if readers.is_empty() {
        anyhow::bail!("no UC1104 keyboard is connected");
    }
    shared.input.capture_ready.store(true, Ordering::Release);
    let mut buffer = [0_u8; 64];
    loop {
        for (device_id, device, pressed) in &mut readers {
            if !shared.input.engaged.load(Ordering::Acquire) {
                *pressed = [false; 9];
            }
            let count = device
                .read_timeout(&mut buffer, 10)
                .context("failed to read raw UC1104 keyboard input")?;
            if count < 3 || !shared.input.engaged.load(Ordering::Acquire) {
                continue;
            }
            let mut next = [false; 9];
            for &usage in &buffer[2..count] {
                if (0x68..=0x70).contains(&usage) {
                    next[usize::from(usage - 0x68)] = true;
                }
            }
            for zone in 0..9 {
                if next[zone] != pressed[zone] {
                    dispatcher.zone_for_device(device_id, zone, next[zone]);
                }
            }
            *pressed = next;
        }
    }
}

fn finish(pointer: *mut c_void) {
    TAP.store(std::ptr::null_mut(), Ordering::Release);
    CALLBACK.store(std::ptr::null_mut(), Ordering::Release);
    unsafe { drop(Box::from_raw(pointer.cast::<Box<Callback>>())) };
}

unsafe extern "C" fn raw_callback(_proxy: Ref, kind: u32, event: Ref, _user_info: Ref) -> Ref {
    if kind == 0xffff_fffe || kind == 0xffff_ffff {
        let tap = TAP.load(Ordering::Acquire);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return event;
    }
    let pointer = CALLBACK.load(Ordering::Acquire);
    if pointer.is_null() || event.is_null() {
        return event;
    }
    let callback = unsafe { &mut *pointer.cast::<Box<Callback>>() };
    let code = unsafe { CGEventGetIntegerValueField(event, 9) };
    if callback(code, kind) {
        unsafe { CGEventSetType(event, 0) };
    }
    event
}

fn zone_for_code(code: i64) -> Option<usize> {
    const CODES: [i64; 9] = [105, 107, 113, 106, 64, 79, 80, 90, 91];
    CODES.iter().position(|item| *item == code)
}
