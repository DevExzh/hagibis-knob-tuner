use super::ActiveApplication;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

pub fn current() -> Option<ActiveApplication> {
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process_id);
    }
    if process_id == 0 {
        return None;
    }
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
