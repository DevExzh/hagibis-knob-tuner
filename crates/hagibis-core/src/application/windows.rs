use super::{ActiveApplication, ApplicationChoice, ApplicationIcon};
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW,
    ReleaseDC,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, EnumWindows, GetForegroundWindow, GetIconInfo, GetWindowThreadProcessId, ICONINFO,
    IsWindowVisible,
};

pub fn current() -> Option<ActiveApplication> {
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process_id);
    }
    (process_id != 0)
        .then(|| application_from_process(process_id))
        .flatten()
}

pub fn discover() -> Vec<ApplicationChoice> {
    let mut applications = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect_application),
            &mut applications as *mut Vec<ActiveApplication> as LPARAM,
        );
    }
    applications.iter().map(ApplicationChoice::from).collect()
}

pub fn load_icon(source: &std::path::Path) -> Option<ApplicationIcon> {
    let wide: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut icon = std::ptr::null_mut();
    let result = unsafe { ExtractIconExW(wide.as_ptr(), 0, &mut icon, std::ptr::null_mut(), 1) };
    if result == 0 || icon.is_null() {
        return None;
    }
    let mut icon_info = ICONINFO::default();
    if unsafe { GetIconInfo(icon, &mut icon_info) } == 0 {
        unsafe { DestroyIcon(icon) };
        return None;
    }
    let mut bitmap = BITMAP::default();
    let valid = !icon_info.hbmColor.is_null()
        && unsafe {
            GetObjectW(
                icon_info.hbmColor,
                size_of::<BITMAP>() as i32,
                (&mut bitmap as *mut BITMAP).cast(),
            ) != 0
        }
        && bitmap.bmWidth > 0
        && bitmap.bmHeight > 0;
    let result = if valid {
        let width = bitmap.bmWidth as u32;
        let height = bitmap.bmHeight as u32;
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFO>() as u32;
        info.bmiHeader.biWidth = width as i32;
        info.bmiHeader.biHeight = -(height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut rgba = vec![0_u8; width as usize * height as usize * 4];
        let dc = unsafe { GetDC(std::ptr::null_mut()) };
        let lines = unsafe {
            GetDIBits(
                dc,
                icon_info.hbmColor,
                0,
                height,
                rgba.as_mut_ptr().cast(),
                &mut info,
                DIB_RGB_COLORS,
            )
        };
        unsafe { ReleaseDC(std::ptr::null_mut(), dc) };
        if lines == 0 {
            None
        } else {
            let all_transparent = rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0);
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
                if all_transparent {
                    pixel[3] = 255;
                }
            }
            Some(ApplicationIcon {
                width,
                height,
                rgba,
            })
        }
    } else {
        None
    };
    if !icon_info.hbmColor.is_null() {
        unsafe { DeleteObject(icon_info.hbmColor) };
    }
    if !icon_info.hbmMask.is_null() {
        unsafe { DeleteObject(icon_info.hbmMask) };
    }
    unsafe { DestroyIcon(icon) };
    result
}

unsafe extern "system" fn collect_application(window: HWND, data: LPARAM) -> i32 {
    let applications = unsafe { &mut *(data as *mut Vec<ActiveApplication>) };
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(window, &mut process_id);
    }
    if unsafe { IsWindowVisible(window) } != 0
        && process_id != 0
        && !applications
            .iter()
            .any(|application| application.process_id == process_id)
        && let Some(application) = application_from_process(process_id)
    {
        applications.push(application);
    }
    1
}

fn application_from_process(process_id: u32) -> Option<ActiveApplication> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return None;
    }
    let mut path = vec![0_u16; 32_768];
    let mut length = path.len() as u32;
    let result =
        unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) != 0 };
    unsafe { CloseHandle(process) };
    if !result {
        return None;
    }
    path.truncate(length as usize);
    let executable = String::from_utf16_lossy(&path);
    let name = std::path::Path::new(&executable)
        .file_stem()
        .and_then(|name| name.to_str())?
        .to_owned();
    Some(ActiveApplication {
        process_id,
        name,
        executable,
        bundle_id: None,
    })
}
