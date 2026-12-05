use super::{ActiveApplication, ApplicationChoice};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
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
