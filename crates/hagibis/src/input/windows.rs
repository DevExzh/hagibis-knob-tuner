use super::Dispatcher;
use crate::runtime::RuntimeEvent;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

type Callback = dyn FnMut(u32, bool) -> bool;

static CALLBACK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static HOOK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn run(dispatcher: Dispatcher) {
    let shared = dispatcher.shared.clone();
    let dispatcher = std::sync::Mutex::new(dispatcher);
    let callback: Box<Callback> = Box::new(move |code, pressed| {
        let Ok(mut dispatcher) = dispatcher.lock() else {
            return false;
        };
        if std::env::var_os("HAGIBIS_DEBUG_INPUT").is_some() {
            dispatcher.shared.send(RuntimeEvent::Log(format!(
                "os key event: code={code} pressed={pressed}"
            )));
        }
        if let Some(zone) =
            zone_for_code(code).filter(|_| dispatcher.shared.input.engaged.load(Ordering::Acquire))
        {
            dispatcher.zone(zone, pressed);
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
        shared.backend_failed("the Windows keyboard hook is already installed".into());
        return;
    }

    let hook = unsafe { SetWindowsHookExW(13, Some(raw_callback), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        finish(pointer);
        let error = std::io::Error::last_os_error();
        shared.backend_failed(format!("cannot install the Windows keyboard hook: {error}"));
        return;
    }
    HOOK.store(hook, Ordering::Release);
    shared.input.capture_ready.store(true, Ordering::Release);
    shared.backend_ready();

    let mut message: MSG = unsafe { std::mem::zeroed() };
    let result = loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result <= 0 {
            break result;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    };
    unsafe { UnhookWindowsHookEx(hook) };
    finish(pointer);
    if result < 0 {
        let error = std::io::Error::last_os_error();
        shared.backend_failed(format!("Windows keyboard message loop failed: {error}"));
    } else {
        shared.backend_failed("the Windows keyboard hook stopped".into());
    }
}

fn finish(pointer: *mut c_void) {
    HOOK.store(std::ptr::null_mut(), Ordering::Release);
    CALLBACK.store(std::ptr::null_mut(), Ordering::Release);
    unsafe { drop(Box::from_raw(pointer.cast::<Box<Callback>>())) };
}

unsafe extern "system" fn raw_callback(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 {
        let message = wparam as u32;
        let pressed = match message {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(pressed) = pressed {
            let pointer = CALLBACK.load(Ordering::Acquire);
            if !pointer.is_null() {
                let callback = unsafe { &mut *pointer.cast::<Box<Callback>>() };
                let keyboard = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
                if callback(keyboard.vkCode, pressed) {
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
